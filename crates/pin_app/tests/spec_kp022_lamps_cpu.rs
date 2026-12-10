//! KP-022 / #102 Independent Tester GPU-free spec tests: the lamp sources
//! `TableVisuals::of` derives from a table's `[[lamps]]` and their constants
//! (REQ-VIS-004, docs/SPEC.md §7.4; Appendix A `[[lamps]]`), and the R11
//! robustness of that derivation over hostile `[[lamps]]` data.
//!
//! Black box: only the public API named in the #102 brief is used
//! (`LampSource`, `TableVisuals::lamp_sources`, the `*_RANGE_M`,
//! `*_INTENSITY` and `LAMP_INSERT_LIFT_M` constants).

#![allow(clippy::needless_range_loop)]

mod spec_kp022_support;

use pin_app::orchestrator::{
    FLASHER_DEFAULT_RANGE_M, FLASHER_LIGHT_INTENSITY, GI_LIGHT_INTENSITY, GI_LIGHT_RANGE_M,
    INSERT_LIGHT_INTENSITY, INSERT_LIGHT_RANGE_M, LAMP_INSERT_LIFT_M, LampSource, TableVisuals,
    load_checked, validate_table,
};
use pin_core::schema::table::{LampKind, LampResponse, TableManifest};
use pin_core::snapshot::MAX_LAMPS;
use pin_sim::SimConfig;
use proptest::prelude::*;
use spec_kp022_support::{
    GREYBOX_INSERTS, build_bundle, lamp_entry, link_bundle, on_big_stack, scratch,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What a loaded bundle gives the checks: the visuals, the bundle's merged
/// manifest and the lamp index (`LampId`) of every `[[lamps]]` id.
struct Loaded {
    visuals: TableVisuals,
    manifest: TableManifest,
    index_of: BTreeMap<String, usize>,
}

fn load(dir: &Path) -> Loaded {
    let dir = dir.to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&checked, SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        let text = std::fs::read_to_string(dir.join("table.toml")).unwrap();
        let manifest = TableManifest::from_toml_str(&text).expect("bundle table.toml");
        let index_of = manifest
            .lamps
            .iter()
            .map(|l| {
                let i = sim
                    .ids()
                    .get(pin_assets::IdKind::Lamp, &l.id)
                    .unwrap_or_else(|| panic!("lamp id {}", l.id));
                (l.id.clone(), usize::from(i))
            })
            .collect();
        Loaded {
            visuals: TableVisuals::of(&checked),
            manifest,
            index_of,
        }
    })
}

/// Explicit positions (mm, playfield coordinates) and the flasher radius
/// the edited grey box uses.
const POWERBALL_POS_MM: [f32; 3] = [210.0, 333.0, 25.0];
const LOGO_POS_MM: [f32; 3] = [260.0, 700.0, 60.0];
const LOGO_RADIUS_MM: f32 = 180.0;

/// The grey box with both `[[inserts]]` (tagged meshes) and no explicit
/// lamp positions.
fn greybox_inserts() -> &'static Path {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let d = scratch("greybox_inserts");
        build_bundle("greybox", &d, GREYBOX_INSERTS, &|_| {});
        d
    })
}

/// The grey box with explicit lamp positions, a flasher radius and an
/// incandescent GI lamp added (no inserts).
fn greybox_positioned() -> &'static Path {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let d = scratch("greybox_positioned");
        build_bundle("greybox", &d, "", &|t| {
            let arr = |p: [f32; 3]| {
                toml::Value::Array(
                    p.iter()
                        .map(|v| toml::Value::Float(f64::from(*v)))
                        .collect(),
                )
            };
            let pb = lamp_entry(t, "powerball_lamp");
            pb.insert("position".into(), arr(POWERBALL_POS_MM));
            let logo = lamp_entry(t, "backglass_logo");
            logo.insert("position".into(), arr(LOGO_POS_MM));
            logo.insert(
                "radius".into(),
                toml::Value::Float(f64::from(LOGO_RADIUS_MM)),
            );
            logo.insert("color".into(), toml::Value::String("#ffffff".into()));
            logo.insert(
                "response".into(),
                toml::Value::String("incandescent".into()),
            );
            let mut gi = toml::Table::new();
            gi.insert("id".into(), toml::Value::String("kp022_gi_left".into()));
            gi.insert("number".into(), toml::Value::Integer(60));
            gi.insert("kind".into(), toml::Value::String("gi".into()));
            gi.insert("color".into(), toml::Value::String("#fff0c0".into()));
            gi.insert(
                "response".into(),
                toml::Value::String("incandescent".into()),
            );
            gi.insert("position".into(), arr([30.0, 500.0, 15.0]));
            t.get_mut("lamps")
                .and_then(|l| l.as_array_mut())
                .unwrap()
                .push(toml::Value::Table(gi));
        });
        d
    })
}

/// The Apex Circuit bundle with both `[[inserts]]`-free defaults.
fn apex() -> &'static Path {
    static D: OnceLock<PathBuf> = OnceLock::new();
    D.get_or_init(|| {
        let d = scratch("apex");
        build_bundle("apex_circuit", &d, "", &|_| {});
        d
    })
}

/// `#rrggbb` channel bytes (`None` for any other string).
fn hex(c: &str) -> Option<[u8; 3]> {
    let h = c.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

/// The invariants every table's lamp sources hold (REQ-VIS-004, Appendix A).
fn check_invariants(l: &Loaded, tag: &str) {
    let by_index: BTreeMap<usize, &pin_core::schema::table::LampDef> = l
        .manifest
        .lamps
        .iter()
        .map(|d| (l.index_of[&d.id], d))
        .collect();
    let src = &l.visuals.lamp_sources;
    for w in src.windows(2) {
        assert!(
            w[0].lamp < w[1].lamp,
            "{tag}: lamp_sources not in ascending lamp order: {} then {}",
            w[0].lamp,
            w[1].lamp
        );
    }
    for s in src {
        assert!(s.lamp < MAX_LAMPS, "{tag}: lamp {} >= MAX_LAMPS", s.lamp);
        let def = by_index
            .get(&s.lamp)
            .unwrap_or_else(|| panic!("{tag}: source lamp {} indexes no [[lamps]]", s.lamp));
        assert_eq!(s.kind, def.kind, "{tag}: {} kind", def.id);
        assert_eq!(
            s.incandescent,
            def.response == LampResponse::Incandescent,
            "{tag}: {} response",
            def.id
        );
        assert!(
            s.position.iter().all(|v| v.is_finite()),
            "{tag}: {} position {:?}",
            def.id,
            s.position
        );
        assert!(
            s.color
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c)),
            "{tag}: {} colour {:?}",
            def.id,
            s.color
        );
        // A radius a table can use (finite, positive, up to 5 m: far beyond
        // any playfield) is kept exactly, mm to m. Any other radius (NaN,
        // inf, <= 0, absurdly large) must not reach the light as is: the API
        // may refuse it, and then it says so in `TableVisuals::warnings`
        // (naming the lamp and its radius) and the source has no radius
        // (the default reach); a kept value is checked finite and positive
        // below.
        if s.kind == LampKind::Flasher
            && let Some(r) = def.radius
        {
            let usable = r.is_finite() && r / 1000.0 > 0.0;
            if usable && r <= 5000.0 {
                assert_eq!(
                    s.radius_m,
                    Some(r / 1000.0),
                    "{tag}: {} radius {r} mm",
                    def.id
                );
            } else if s.radius_m != Some(r / 1000.0) {
                assert_eq!(s.radius_m, None, "{tag}: {} radius {r} mm", def.id);
                assert!(
                    l.visuals
                        .warnings
                        .iter()
                        .any(|w| w.contains(&def.id) && w.contains("radius")),
                    "{tag}: {} radius {r} mm refused without a warning: {:?}",
                    def.id,
                    l.visuals.warnings
                );
            }
        }
        if let Some(rm) = s.radius_m {
            assert!(
                rm.is_finite() && rm > 0.0,
                "{tag}: {} radius_m {rm}",
                def.id
            );
        }
        // The colour follows the `#rrggbb` hex (whatever the sRGB to linear
        // transfer): channel order is kept, white is 1, black is 0.
        if let Some(c) = &def.color
            && let Some(b) = hex(c)
        {
            for i in 0..3 {
                for j in 0..3 {
                    if b[i] > b[j] {
                        assert!(
                            s.color[i] > s.color[j],
                            "{tag}: {} colour {:?} does not follow {c}",
                            def.id,
                            s.color
                        );
                    }
                }
                if b[i] == 255 {
                    assert!(
                        (s.color[i] - 1.0).abs() < 1e-4,
                        "{tag}: {c} -> {:?}",
                        s.color
                    );
                }
                if b[i] == 0 {
                    assert!(s.color[i].abs() < 1e-4, "{tag}: {c} -> {:?}", s.color);
                }
            }
        }
    }
}

#[test]
fn req_vis_004_lamp_constants() {
    assert_eq!(LAMP_INSERT_LIFT_M, 0.004);
    assert_eq!(INSERT_LIGHT_RANGE_M, 0.25);
    assert_eq!(GI_LIGHT_RANGE_M, 0.6);
    assert_eq!(FLASHER_DEFAULT_RANGE_M, 0.3);
    for (n, v) in [
        ("INSERT_LIGHT_INTENSITY", INSERT_LIGHT_INTENSITY),
        ("GI_LIGHT_INTENSITY", GI_LIGHT_INTENSITY),
        ("FLASHER_LIGHT_INTENSITY", FLASHER_LIGHT_INTENSITY),
    ] {
        assert!(v.is_finite() && v > 0.0, "{n} = {v}");
    }
    const { assert!(FLASHER_LIGHT_INTENSITY >= INSERT_LIGHT_INTENSITY) };
    println!(
        "intensities: insert {INSERT_LIGHT_INTENSITY}, gi {GI_LIGHT_INTENSITY}, \
         flasher {FLASHER_LIGHT_INTENSITY}"
    );
}

#[test]
fn req_vis_004_greybox_lamp_sources_from_tagged_insert_meshes() {
    let l = load(greybox_inserts());
    check_invariants(&l, "greybox+inserts");
    // Neither grey-box lamp has a position, both have tagged meshes: each
    // source sits at the centroid of its tagged vertices (through `model`),
    // lifted by LAMP_INSERT_LIFT_M along table +z.
    for id in ["powerball_lamp", "backglass_logo"] {
        let i = l.index_of[id];
        let mut acc = [0.0f64; 3];
        let mut n = 0.0f64;
        for m in l.visuals.meshes.iter().filter(|m| m.lamp == Some(i)) {
            for p in &m.positions {
                for r in 0..3 {
                    acc[r] += f64::from(m.model[0][r]) * f64::from(p[0])
                        + f64::from(m.model[1][r]) * f64::from(p[1])
                        + f64::from(m.model[2][r]) * f64::from(p[2])
                        + f64::from(m.model[3][r]);
                }
                n += 1.0;
            }
        }
        assert!(n > 0.0, "{id}: no mesh tagged with lamp {i}");
        let want = [
            acc[0] / n,
            acc[1] / n,
            acc[2] / n + f64::from(LAMP_INSERT_LIFT_M),
        ];
        let s = l
            .visuals
            .lamp_sources
            .iter()
            .find(|s| s.lamp == i)
            .unwrap_or_else(|| panic!("{id}: no source"));
        for k in 0..3 {
            assert!(
                (f64::from(s.position[k]) - want[k]).abs() < 1e-4,
                "{id}: source at {:?}, want tagged-mesh centroid + lift {want:?}",
                s.position
            );
        }
        println!("{id}: {s:?}");
    }
}

#[test]
fn req_vis_004_greybox_without_positions_or_meshes_has_no_sources() {
    // The plain grey box: no lamp has `position` and no mesh is tagged with
    // a lamp, so no source at all.
    let d = scratch("greybox_plain");
    build_bundle("greybox", &d, "", &|_| {});
    let l = load(&d);
    check_invariants(&l, "greybox");
    let tagged: Vec<usize> = l.visuals.meshes.iter().filter_map(|m| m.lamp).collect();
    for s in &l.visuals.lamp_sources {
        assert!(
            tagged.contains(&s.lamp),
            "greybox: lamp {} has a source without position or tagged mesh: {s:?}",
            s.lamp
        );
    }
}

#[test]
fn req_vis_004_explicit_position_mm_becomes_metres() {
    let l = load(greybox_positioned());
    check_invariants(&l, "greybox positioned");
    let get = |id: &str| -> &LampSource {
        let i = l.index_of[id];
        l.visuals
            .lamp_sources
            .iter()
            .find(|s| s.lamp == i)
            .unwrap_or_else(|| panic!("{id}: no source"))
    };
    for (id, mm, kind) in [
        ("powerball_lamp", POWERBALL_POS_MM, LampKind::Insert),
        ("backglass_logo", LOGO_POS_MM, LampKind::Flasher),
        ("kp022_gi_left", [30.0, 500.0, 15.0], LampKind::Gi),
    ] {
        let s = get(id);
        assert_eq!(s.kind, kind, "{id}");
        for k in 0..3 {
            assert!(
                (s.position[k] - mm[k] / 1000.0).abs() < 1e-6,
                "{id}: source {:?}, want {mm:?} mm / 1000",
                s.position
            );
        }
    }
    let logo = get("backglass_logo");
    assert_eq!(logo.radius_m, Some(LOGO_RADIUS_MM / 1000.0));
    assert!(logo.incandescent);
    assert_eq!(logo.color, [1.0, 1.0, 1.0]);
    let gi = get("kp022_gi_left");
    assert!(gi.incandescent);
    assert!(!get("powerball_lamp").incandescent, "powerball_lamp is led");
}

#[test]
fn req_vis_004_apex_circuit_lamp_sources_hold_the_invariants() {
    let l = load(apex());
    check_invariants(&l, "apex_circuit");
    println!(
        "apex_circuit: {} lamps, {} sources",
        l.manifest.lamps.len(),
        l.visuals.lamp_sources.len()
    );
}

// ------------------------------------------------------- R11: hostile [[lamps]]

/// One hostile lamp field value.
#[derive(Clone, Debug)]
enum Field {
    Float(f64),
    Str(String),
    Arr(Vec<f64>),
    Int(i64),
    Bool,
}

impl Field {
    fn value(&self) -> toml::Value {
        match self {
            Field::Float(f) => toml::Value::Float(*f),
            Field::Str(s) => toml::Value::String(s.clone()),
            Field::Arr(a) => toml::Value::Array(a.iter().map(|v| toml::Value::Float(*v)).collect()),
            Field::Int(i) => toml::Value::Integer(*i),
            Field::Bool => toml::Value::Boolean(true),
        }
    }
}

fn hostile_f64() -> impl Strategy<Value = f64> {
    prop_oneof![
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
        Just(0.0),
        Just(-0.0),
        Just(1e300),
        Just(-1e300),
        Just(f64::from(f32::MAX) * 4.0),
        Just(1e-320),
        -1e6..1e6f64,
        any::<f64>(),
    ]
}

fn field() -> impl Strategy<Value = Field> {
    prop_oneof![
        hostile_f64().prop_map(Field::Float),
        // Random bytes (lossy UTF-8) and colour-shaped junk.
        proptest::collection::vec(any::<u8>(), 0..12)
            .prop_map(|b| Field::Str(String::from_utf8_lossy(&b).into_owned())),
        "#[0-9a-fA-FxyzG#-]{0,9}".prop_map(Field::Str),
        proptest::collection::vec(hostile_f64(), 0..5).prop_map(Field::Arr),
        any::<i64>().prop_map(Field::Int),
        Just(Field::Bool),
    ]
}

/// A field value of the right TOML type for `FIELDS[i]` (mostly) or of a
/// random type (sometimes).
fn typed_field(i: usize) -> BoxedStrategy<Field> {
    let typed = match i {
        // color: colour-shaped junk, random bytes, valid hex.
        0 => prop_oneof![
            "#[0-9a-fA-F]{6}".prop_map(Field::Str),
            "#[0-9a-fA-FxyzG#-]{0,9}".prop_map(Field::Str),
            proptest::collection::vec(any::<u8>(), 0..12)
                .prop_map(|b| Field::Str(String::from_utf8_lossy(&b).into_owned())),
        ]
        .boxed(),
        // position: three hostile floats (sometimes another length).
        1 => prop_oneof![
            4 => proptest::collection::vec(hostile_f64(), 3).prop_map(Field::Arr),
            1 => proptest::collection::vec(hostile_f64(), 0..6).prop_map(Field::Arr),
        ]
        .boxed(),
        // radius: a hostile float.
        2 => hostile_f64().prop_map(Field::Float).boxed(),
        // kind: a valid kind (so the other fields reach TableVisuals::of).
        3 => prop_oneof![
            Just(Field::Str("insert".into())),
            Just(Field::Str("gi".into())),
            Just(Field::Str("flasher".into())),
        ]
        .boxed(),
        _ => prop_oneof![
            Just(Field::Str("led".into())),
            Just(Field::Str("incandescent".into())),
        ]
        .boxed(),
    };
    prop_oneof![6 => typed, 1 => field()].boxed()
}

/// One lamp's overrides: (field index, value) pairs.
fn lamp_edit() -> impl Strategy<Value = Vec<(usize, Field)>> {
    proptest::collection::vec(
        (0usize..5).prop_flat_map(|i| typed_field(i).prop_map(move |f| (i, f))),
        0..5,
    )
}

const FIELDS: [&str; 5] = ["color", "position", "radius", "kind", "response"];

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 192,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x4b50_3032_325f_6c70),
        ..ProptestConfig::default()
    })]

    /// R11 / REQ-VIS-004: hostile `color`, `position`, `radius`, `kind` and
    /// `response` values in `[[lamps]]` never panic validation or
    /// `TableVisuals::of`; when the table is accepted, every source holds
    /// the invariants (finite position, colour in 0..=1, ascending lamps).
    #[test]
    fn req_vis_004_r11_hostile_lamp_fields_never_panic(
        edits in proptest::collection::vec(lamp_edit(), 2),
        raw in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let base = greybox_inserts();
        let d = scratch("hostile");
        link_bundle(base, &d);
        let text = std::fs::read_to_string(base.join("table.toml")).unwrap();
        let mut t: toml::Table = toml::from_str(&text).unwrap();
        for (lamp, edit) in ["powerball_lamp", "backglass_logo"].iter().zip(&edits) {
            let e = lamp_entry(&mut t, lamp);
            for (f, v) in edit {
                e.insert(FIELDS[*f].into(), v.value());
            }
        }
        let mut out = toml::to_string(&t).unwrap().into_bytes();
        // About every eighth case also gets raw random bytes appended (a broken
        // trailing [[lamps]] fragment).
        if raw.len().is_multiple_of(8) {
            out.extend_from_slice(b"\n[[lamps]]\n");
            out.extend_from_slice(&raw);
        }
        std::fs::write(d.join("table.toml"), out).unwrap();
        let dir = d.clone();
        let res = on_big_stack(move || -> Result<Option<Loaded>, String> {
            let checked = match validate_table(&dir) {
                Ok(c) => c,
                Err(_) => return Ok(None),
            };
            let visuals = TableVisuals::of(&checked);
            let sim = match load_checked(&checked, SimConfig::default()) {
                Ok(s) => s,
                // Loading may refuse; TableVisuals::of already ran.
                Err(_) => return Ok(None),
            };
            let text = std::fs::read_to_string(dir.join("table.toml")).unwrap();
            let manifest = TableManifest::from_toml_str(&text).map_err(|e| e.to_string())?;
            let mut index_of = BTreeMap::new();
            for l in &manifest.lamps {
                let i = sim
                    .ids()
                    .get(pin_assets::IdKind::Lamp, &l.id)
                    .ok_or_else(|| format!("lamp id {}", l.id))?;
                index_of.insert(l.id.clone(), usize::from(i));
            }
            Ok(Some(Loaded { visuals, manifest, index_of }))
        });
        let _ = std::fs::remove_dir_all(&d);
        match res {
            Ok(Some(l)) => check_invariants(&l, "hostile"),
            Ok(None) => {}
            Err(e) => prop_assert!(false, "accepted table but {e}"),
        }
    }
}
