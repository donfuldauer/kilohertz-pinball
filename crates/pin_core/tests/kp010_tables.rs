//! KP-010 (#90) acceptance H. Greybox exercises generator defaults, while
//! Apex Circuit, Sky Deck and Feature Lab use themed and visual-only parts.

mod kp010_common;

use kp010_common::{TABLES, layout};
use pin_core::schema::parts::{PartKind, Shape};
use pin_core::schema::physics::DEFAULT_PHYSICS_TOML;
use pin_core::schema::table::SplineKind;
use pin_core::{LayoutManifest, Material, PhysicsDefaults, TableManifest};

/// Greybox retains the legacy palette and appends a discharge guide style.
const LEGACY: [usize; 1] = [0];
/// Index into `TABLES` of the redesigned Apex Circuit.
const APEX: usize = 1;

fn load(i: usize) -> (TableManifest, LayoutManifest) {
    let (name, t, l) = TABLES[i];
    let t = TableManifest::from_toml_str(t).unwrap_or_else(|e| panic!("{name} table: {e}"));
    let l = LayoutManifest::from_toml_str(l).unwrap_or_else(|e| panic!("{name} layout: {e}"));
    (t, l)
}

/// The original Greybox source precedes its appended style and bindings.
/// Keep the unstyled parser and generator acceptance cases exercised as well
/// as testing the shipped table with its discharge guide and wireform mesh.
fn legacy_source(i: usize) -> &'static str {
    TABLES[i].1.split_once("[[part_styles]]").unwrap().0
}

#[test]
fn req_build_005_greybox_changes_only_the_discharge_guide_and_wire_visual() {
    let (t, l) = load(0);
    assert!(t.theme.is_none() && t.materials.is_empty());
    assert_eq!(t.part_styles.len(), 1);
    assert_eq!(t.parts.len(), 2);
    assert_eq!(
        TableManifest::from_toml_str(&t.to_toml_string().unwrap()).unwrap(),
        t
    );
    let parts = check_layout_elements("greybox", &t, &l, &[(14, 38.0)], false);
    let legacy = TableManifest::from_toml_str(legacy_source(0))
        .unwrap()
        .all_parts(&l)
        .unwrap();
    assert_eq!(parts.len(), legacy.len() + 1);
    for part in parts {
        if part.name == "ramp_tubes" {
            assert_eq!(part.bind.as_deref(), Some("splines:ramp_wire"));
            assert_eq!(part.kind, PartKind::Wireform);
            assert_eq!(part.style, "wireform_chrome");
            assert_eq!(part.fields.tube_radius, Some(1.5));
            assert_eq!(part.fields.tube_sides, Some(16));
        } else if part.name == "walls[14]" {
            assert_eq!(part.material.unwrap().def.id, "wood_painted");
        } else {
            let old = legacy.iter().find(|p| p.name == part.name).unwrap();
            assert_eq!(&part, old);
        }
    }
}

/// REQ-BUILD-005: the legacy tables parse, round-trip equal, and none of the new keys is
/// present.
#[test]
fn req_build_005_legacy_tables_parse_and_round_trip_without_new_keys() {
    for i in LEGACY {
        let (name, _, l_src) = &TABLES[i];
        let t_src = legacy_source(i);
        let t = TableManifest::from_toml_str(t_src).unwrap();
        let l = LayoutManifest::from_toml_str(l_src).unwrap();
        assert!(t.theme.is_none(), "{name}");
        assert!(t.materials.is_empty(), "{name}");
        assert!(t.part_styles.is_empty(), "{name}");
        assert!(t.parts.is_empty(), "{name}");
        let t_text = t.to_toml_string().unwrap();
        assert_eq!(TableManifest::from_toml_str(&t_text).unwrap(), t, "{name}");
        let l_text = l.to_toml_string().unwrap();
        assert_eq!(LayoutManifest::from_toml_str(&l_text).unwrap(), l, "{name}");
        for key in ["[theme]", "[[materials]]", "[[part_styles]]", "[[parts]]"] {
            assert!(!t_text.contains(key), "{name}: {key} serialised");
            assert!(!t_src.contains(key), "{name}: {key} in source");
        }
        for key in ["style", "overrides", "surface", "rotation_deg", "[[parts]]"] {
            assert!(!l_src.contains(key), "{name}: {key} in layout");
        }
    }
}

/// REQ-BUILD-005: with no `[theme]` the effective theme of a legacy table is `meta.name` and
/// `meta.palette`.
#[test]
fn req_build_005_legacy_tables_keep_title_and_palette() {
    for i in LEGACY {
        let (t, _) = load(i);
        let th = t.effective_theme();
        assert_eq!(th.title, t.meta.name);
        let want: Vec<[u8; 3]> = t
            .meta
            .palette
            .iter()
            .map(|c| pin_core::schema::parts::parse_color(c).expect("shipped palettes are valid"))
            .collect();
        assert_eq!(th.palette, want);
        assert_eq!(th.motif, pin_core::schema::parts::DEFAULT_MOTIF);
        assert!(th.fonts.is_empty());
    }
}

/// Asserts every layout element of `t`/`l` resolves to the part the generator rule requires:
/// posts rubber → rubber else steel at diameter 2r; walls and decks their own material; lane
/// guides and ramps steel; posts, lane guides and every wall but those in `tall` at
/// `wall_height`; inserts lifted 0.1 mm; wireform tube 1.5 mm with 8 sides; and every
/// touchable part has a material pair with a ball material. With `builtin_ids` each wall
/// also uses the built-in library material named for its physical one (a styled table may
/// restyle it). Returns the resolved parts.
fn check_layout_elements(
    name: &str,
    t: &TableManifest,
    l: &LayoutManifest,
    tall: &[(usize, f32)],
    builtin_ids: bool,
) -> Vec<pin_core::schema::parts::ResolvedPart> {
    let physics = PhysicsDefaults::from_toml_str(DEFAULT_PHYSICS_TOML).unwrap();
    let parts = t.all_parts(l).unwrap_or_else(|e| panic!("{name}: {e}"));
    let wh = l.playfield.wall_height;
    let by = |p: &str| parts.iter().find(|r| r.name == p).unwrap();
    for (k, w) in l.walls.iter().enumerate() {
        let r = by(&format!("walls[{k}]"));
        let want_h = tall.iter().find(|(i, _)| *i == k).map_or(wh, |(_, h)| *h);
        assert_eq!(r.kind, PartKind::Wall);
        assert_eq!(r.physical(), Some(w.material), "{name} walls[{k}]");
        if builtin_ids {
            assert_eq!(r.material.as_ref().unwrap().def.id, w.material.name());
        }
        assert_eq!(r.fields.height, Some(want_h), "{name} walls[{k}]");
        assert_eq!(r.placement.position, [0.0; 3]);
    }
    for (k, p) in l.posts.iter().enumerate() {
        let r = by(&format!("posts[{k}]"));
        assert_eq!(r.kind, PartKind::Post);
        let want = if p.rubber {
            Material::Rubber
        } else {
            Material::Steel
        };
        assert_eq!(r.physical(), Some(want), "{name} posts[{k}]");
        assert_eq!(r.fields.diameter, Some(2.0 * p.radius));
        assert_eq!(r.fields.height, Some(wh));
        assert_eq!(r.placement.position, [p.position[0], p.position[1], 0.0]);
        assert_eq!(r.placement.rotation_deg, [0.0; 3]);
    }
    for k in 0..l.lanes.len() {
        let r = by(&format!("lanes[{k}]"));
        assert_eq!(r.kind, PartKind::LaneGuide);
        assert_eq!(r.physical(), Some(Material::Steel));
        assert_eq!(r.fields.height, Some(wh));
    }
    for (k, ramp) in l.ramps.iter().enumerate() {
        let r = by(&format!("ramps[{k}]"));
        assert_eq!(r.physical(), Some(Material::Steel), "{name} ramps[{k}]");
        let kind = t
            .splines
            .iter()
            .find(|s| s.id == ramp.spline)
            .map(|s| s.kind);
        if kind == Some(SplineKind::Guide) {
            assert_eq!(r.kind, PartKind::LaneGuide);
            assert_eq!(r.fields.height, Some(wh));
        } else {
            assert_eq!(r.kind, PartKind::Wireform);
            assert_eq!(r.fields.tube_radius, Some(1.5));
            assert_eq!(r.fields.tube_sides, Some(8));
        }
    }
    for (k, d) in l.decks.iter().enumerate() {
        let r = by(&format!("decks[{k}]"));
        assert_eq!(r.kind, PartKind::Deck);
        assert_eq!(r.physical(), Some(d.material));
        assert_eq!(r.placement.position, [0.0, 0.0, d.z]);
    }
    for (k, ins) in l.inserts.iter().enumerate() {
        let r = by(&format!("inserts[{k}]"));
        assert_eq!(r.kind, PartKind::Insert);
        assert_eq!(r.fields.lift, Some(0.1));
        assert_eq!(r.fields.size, Some(ins.size));
        assert_eq!(r.fields.shape, Some(Shape::from(ins.shape)));
        assert_eq!(r.physical(), None);
        assert_eq!(
            r.placement.position,
            [ins.position[0], ins.position[1], 0.0]
        );
    }
    t.check_physical_pairs(l, &physics)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    l.check_parts(t).unwrap();
    parts
}

/// REQ-BUILD-005, REQ-BUILD-004: every element of a legacy table resolves to the generator's
/// values, and the table has no other part.
#[test]
fn req_build_005_legacy_tables_resolve_to_generator_values() {
    for i in LEGACY {
        let (name, _, _) = TABLES[i];
        let t = TableManifest::from_toml_str(legacy_source(i)).unwrap();
        let l = LayoutManifest::from_toml_str(TABLES[i].2).unwrap();
        let parts = check_layout_elements(name, &t, &l, &[], true);
        let n = l.walls.len()
            + l.posts.len()
            + l.lanes.len()
            + l.ramps.len()
            + l.decks.len()
            + l.inserts.len();
        assert_eq!(parts.len(), n, "{name}");
    }
}

/// REQ-BUILD-005, SPEC Appendix A.5, REQ-TBL-001: the redesigned Apex Circuit parses and
/// round-trips equal, and its effective theme is its `[theme]`, not `meta`.
#[test]
fn req_build_005_apex_circuit_parses_with_its_own_theme() {
    let (_, t_src, _) = TABLES[APEX];
    let (t, l) = load(APEX);
    let t_text = t.to_toml_string().unwrap();
    assert_eq!(TableManifest::from_toml_str(&t_text).unwrap(), t);
    let l_text = l.to_toml_string().unwrap();
    assert_eq!(LayoutManifest::from_toml_str(&l_text).unwrap(), l);
    assert!(t_src.contains("[theme]") && t_src.contains("[[part_styles]]"));
    assert!(t.theme.is_some());
    assert!(!t.part_styles.is_empty() && !t.parts.is_empty());
    let th = t.effective_theme();
    assert_eq!(th.title, "Apex Circuit");
    let want: Vec<[u8; 3]> = ["#0b132b", "#1c2541", "#ff6b35", "#40c0ff", "#ffd040"]
        .iter()
        .map(|c| pin_core::schema::parts::parse_color(c).unwrap())
        .collect();
    assert_eq!(th.palette, want);
    assert_eq!(th.motif, "circuit");
    assert_ne!(th.motif, pin_core::schema::parts::DEFAULT_MOTIF);
}

/// REQ-BUILD-005, REQ-BUILD-004, SPEC Appendix A.5: every Apex Circuit layout element has
/// exactly one resolved part (`walls[k]` and so on) with the generator rule's physical
/// material; the cabinet wall (`walls[0]`) rises to the 90 mm glass height from its part
/// style and every other wall, post and lane guide is the 35 mm `wall_height`. The only other
/// parts are 6 mech-bound flipper parts and 12 visual-only parts (6 GI bulbs, 2 flasher domes,
/// 4 plastics), 18 in all, so a future change is noticed.
#[test]
fn req_build_005_apex_circuit_resolves_layout_elements_plus_visual_parts() {
    let (name, _, _) = TABLES[APEX];
    let (t, l) = load(APEX);
    assert_eq!(l.playfield.wall_height, 35.0);
    // The three ramp guards back the entry arch. A ball can pass under
    // the arch, but must not escape over the walls on either side.
    let guards = [(0, 90.0), (9, 65.0), (10, 65.0), (11, 65.0)];
    let parts = check_layout_elements(name, &t, &l, &guards, false);
    let n = l.walls.len()
        + l.posts.len()
        + l.lanes.len()
        + l.ramps.len()
        + l.decks.len()
        + l.inserts.len();
    let is_element = |p: &&pin_core::schema::parts::ResolvedPart| {
        ["walls[", "posts[", "lanes[", "ramps[", "decks[", "inserts["]
            .iter()
            .any(|s| p.name.starts_with(s))
    };
    assert_eq!(parts.iter().filter(is_element).count(), n);
    let extra: Vec<_> = parts.iter().filter(|p| !is_element(p)).collect();
    assert_eq!(extra.len(), 18);
    assert_eq!(parts.len(), n + 18);
    let count = |k: PartKind| extra.iter().filter(|p| p.kind == k).count();
    assert_eq!(count(PartKind::FlipperBat), 3);
    assert_eq!(count(PartKind::FlipperRubber), 3);
    assert_eq!(count(PartKind::GiBulb), 6);
    assert_eq!(count(PartKind::FlasherDome), 2);
    assert_eq!(count(PartKind::Plastic), 4);
    for p in &extra {
        let mech = matches!(p.kind, PartKind::FlipperBat | PartKind::FlipperRubber);
        let visual = matches!(
            p.kind,
            PartKind::GiBulb | PartKind::FlasherDome | PartKind::Plastic
        );
        assert!(mech || visual, "{}: unexpected kind", p.name);
        if mech {
            assert!(
                p.bind.as_deref().unwrap().starts_with("flippers:"),
                "{}",
                p.name
            );
        }
    }
}

/// REQ-BUILD-005: the A.1 / A.3 fixtures stay verbatim in SPEC.md and unchanged, and the A.3
/// layout resolves against the A.1 table.
#[test]
fn req_build_005_appendix_fixtures_unchanged() {
    let spec = include_str!("../../../docs/SPEC.md");
    for f in [
        include_str!("../fixtures/table.toml"),
        include_str!("../fixtures/layout.toml"),
        include_str!("../fixtures/backglass.toml"),
    ] {
        assert!(spec.contains(f));
    }
    let t = TableManifest::from_toml_str(include_str!("../fixtures/table.toml")).unwrap();
    let parts = t.all_parts(&layout()).unwrap();
    assert_eq!(parts.len(), 6);
}

/// REQ-BUILD-005, REQ-TBL-001. Sky Deck (#120) and Feature Lab (#122) now
/// opt into styling while keeping their authored collision materials.
#[test]
fn req_build_005_sky_and_lab_round_trip_and_resolve_their_parts() {
    for (i, motif, height, wall_height, bulbs, bats) in [
        (2, "dots", 122.0, 35.0, 7, 3),
        (3, "atomic", 112.0, 29.0, 6, 0),
    ] {
        let (name, _, _) = TABLES[i];
        let (t, l) = load(i);
        assert_eq!(
            TableManifest::from_toml_str(&t.to_toml_string().unwrap()).unwrap(),
            t
        );
        assert_eq!(
            LayoutManifest::from_toml_str(&l.to_toml_string().unwrap()).unwrap(),
            l
        );
        assert!(t.theme.is_some());
        assert_eq!(t.effective_theme().motif, motif);
        assert_eq!(t.effective_theme().title, t.meta.name);
        assert_eq!(l.playfield.wall_height, wall_height);
        // The lab's 29 mm guides clear a transferred ball. The wall style
        // raises rolling barriers to 35 mm, with glass-height orbit guards
        // and cabinet. Posts and lanes still inherit the layout default.
        let mut styled = vec![(0, height)];
        if name == "feature_lab" {
            styled.extend((1..22).map(|index| {
                let screen = matches!(index, 1 | 7..=9 | 11);
                (index, if screen { 92.0 } else { 35.0 })
            }));
            styled.push((22, height));
            styled.push((23, 35.0));
        } else {
            // Sky Deck protects the launcher and orbit pockets above the rolling rails.
            styled.extend([
                (1, 100.0),
                (2, 100.0),
                (14, 100.0),
                (15, 100.0),
                (20, 100.0),
            ]);
        }
        let parts = check_layout_elements(name, &t, &l, &styled, false);
        let n = l.walls.len()
            + l.posts.len()
            + l.lanes.len()
            + l.ramps.len()
            + l.decks.len()
            + l.inserts.len();
        let mut spline_parts = 0;
        if name == "sky_deck" {
            let ramp = parts
                .iter()
                .find(|p| p.bind.as_deref() == Some("splines:ramp_wire"))
                .unwrap();
            assert_eq!(ramp.kind, PartKind::Wireform);
            assert_eq!(ramp.fields.tube_radius, Some(1.25));
            spline_parts += 1;
            for (bind, height) in [
                ("splines:ramp_return_left", 2.5),
                ("splines:ramp_return_right", 2.5),
                ("splines:landing_left", 12.0),
                ("splines:landing_crown", 9.0),
            ] {
                let guard = parts
                    .iter()
                    .find(|p| p.bind.as_deref() == Some(bind))
                    .unwrap();
                assert_eq!(guard.kind, PartKind::LaneGuide);
                assert_eq!(guard.fields.height, Some(height), "{bind}");
                spline_parts += 1;
            }
        }
        assert_eq!(parts.len(), n + bulbs + bats + 2 + spline_parts, "{name}");
        for (kind, count) in [
            (PartKind::GiBulb, bulbs),
            (PartKind::FlipperBat, bats),
            (PartKind::Plastic, 2),
        ] {
            assert_eq!(
                parts.iter().filter(|p| p.kind == kind).count(),
                count,
                "{name}"
            );
        }
    }
}
