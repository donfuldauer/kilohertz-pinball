//! #539 KP-242 Implementer tests of the `[cabinet]` settings (requirement
//! 7), the camera default rule (requirement 9 / CONTRACTS E), the plan with
//! role transforms from the config and the parser's bounded random-bytes
//! run (R11). GPU-free; no sleeping, no wall-clock assertions (R6).

use pin_app::orchestrator::{CabinetCameraParams, CameraRig, ScreenRotation};
use pin_app::ui::config::{CabinetConfig, CameraPreset, DisplayMode};
use pin_app::ui::{AppConfig, AppSetting, ApplyTiming, ConfigWarning, changed_settings};
use pin_render::topology::{
    DisplayInfo, DisplayReport, Rect, RoleTransform, Rotation, SurfaceRole, TopologyMode,
    plan_topology, suggest_layout,
};
use proptest::prelude::*;
use std::path::Path;

fn invalid_keys(w: &[ConfigWarning]) -> Vec<String> {
    w.iter()
        .filter_map(|w| match w {
            ConfigWarning::InvalidValue { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// Requirement 7: the defaults are empty and unwritten; the eye default is
/// the Cabinet camera's.
#[test]
fn impl_cabinet_defaults_are_empty_and_unwritten() {
    let c = CabinetConfig::default();
    assert!(c.is_empty());
    assert_eq!(c.layout, "custom");
    assert_eq!(
        [c.eye_x_m, c.eye_y_m, c.eye_z_m],
        CabinetCameraParams::default().eye_table_m
    );
    assert_eq!(
        [c.playfield_rotation, c.backglass_rotation, c.score_rotation],
        [0, 0, 0]
    );
    assert!(!c.playfield_mirror && !c.backglass_mirror && !c.score_mirror);
    assert_eq!([c.panel_width_mm, c.panel_height_mm], [0.0, 0.0]);
    let text = AppConfig::default().to_toml_string().unwrap();
    assert!(!text.contains("[cabinet]"), "{text}");
    // An empty table loads silently and is not written back.
    let l = AppConfig::from_toml_str("[cabinet]\n");
    assert_eq!(l.warnings, []);
    assert!(!l.config.to_toml_string().unwrap().contains("[cabinet]"));
}

const FULL: &str = "[cabinet]\nlayout = \"cabinet3_portrait\"\nplayfield_rotation = 90\n\
backglass_rotation = 180\nscore_rotation = 270\nplayfield_mirror = true\n\
backglass_mirror = true\nscore_mirror = true\npanel_width_mm = 530.5\n\
panel_height_mm = 940.0\neye_x_m = 0.3\neye_y_m = -0.4\neye_z_m = 0.75\n";

/// Requirement 7: every key round-trips (f32 as shortest decimals).
#[test]
fn impl_cabinet_keys_round_trip() {
    let l = AppConfig::from_toml_str(FULL);
    assert_eq!(l.warnings, []);
    let c = &l.config.cabinet;
    assert_eq!(c.layout, "cabinet3_portrait");
    assert_eq!(
        [c.playfield_rotation, c.backglass_rotation, c.score_rotation],
        [90, 180, 270]
    );
    assert!(c.playfield_mirror && c.backglass_mirror && c.score_mirror);
    assert_eq!([c.panel_width_mm, c.panel_height_mm], [530.5, 940.0]);
    assert_eq!([c.eye_x_m, c.eye_y_m, c.eye_z_m], [0.3, -0.4, 0.75]);
    let text = l.config.to_toml_string().unwrap();
    for k in [
        "[cabinet]",
        "panel_width_mm = 530.5",
        "eye_x_m = 0.3",
        "eye_y_m = -0.4",
        "eye_z_m = 0.75",
        "score_rotation = 270",
    ] {
        assert!(text.contains(k), "{k} in {text}");
    }
    let back = AppConfig::from_toml_str(&text);
    assert_eq!(back.warnings, []);
    assert_eq!(back.config, l.config);
    assert_eq!(back.config.to_toml_string().unwrap(), text);
}

/// Requirement 7: each key's invalid values fall back alone with one
/// `cabinet.<key>` warning; the rest of the file is kept.
#[test]
fn impl_cabinet_invalid_values_fall_back_alone() {
    let d = CabinetConfig::default();
    let cases: [(&str, &[&str]); 12] = [
        ("layout", &["\"bogus\"", "3", "true"]),
        (
            "playfield_rotation",
            &["45", "-90", "360", "\"90\"", "70000"],
        ),
        ("backglass_rotation", &["1", "91.0"]),
        ("score_rotation", &["271", "[]"]),
        ("playfield_mirror", &["1", "\"yes\""]),
        ("backglass_mirror", &["{}"]),
        ("score_mirror", &["0.0"]),
        (
            "panel_width_mm",
            &["49.9", "5000.5", "-1.0", "nan", "inf", "\"x\""],
        ),
        ("panel_height_mm", &["10", "1e9", "-inf"]),
        ("eye_x_m", &["10.5", "-11", "nan"]),
        ("eye_y_m", &["-10.01", "inf"]),
        ("eye_z_m", &["0.0", "0.04", "10.1", "-1", "nan"]),
    ];
    for (key, values) in cases {
        for v in values {
            let l = AppConfig::from_toml_str(&format!(
                "wireframe = true\n[cabinet]\n{key} = {v}\nscore_rotation_extra = 1\n"
            ));
            assert!(l.config.wireframe, "{key} = {v}: the rest is kept");
            assert_eq!(
                invalid_keys(&l.warnings),
                [format!("cabinet.{key}")],
                "{key} = {v}: {:?}",
                l.warnings
            );
            let c = &l.config.cabinet;
            let got = AppConfig::from_toml_str(&format!("[cabinet]\n{key} = {v}\n"))
                .config
                .cabinet;
            assert_eq!(
                CabinetConfig {
                    extra: c.extra.clone(),
                    ..got
                },
                CabinetConfig {
                    extra: c.extra.clone(),
                    ..d.clone()
                },
                "{key} = {v} falls back to the default"
            );
        }
    }
    // Valid boundary values load without a warning.
    for ok in [
        "panel_width_mm = 50.0",
        "panel_width_mm = 5000.0",
        "panel_height_mm = 0",
        "eye_x_m = -10.0",
        "eye_z_m = 0.05",
        "eye_z_m = 10",
        "layout = \"custom\"",
        "layout = \"single\"",
    ] {
        let l = AppConfig::from_toml_str(&format!("[cabinet]\n{ok}\n"));
        assert_eq!(l.warnings, [], "{ok}");
    }
}

/// Requirement 7: unknown keys of `[cabinet]` are preserved and reported.
#[test]
fn impl_cabinet_unknown_keys_preserved() {
    let l = AppConfig::from_toml_str("[cabinet]\nfuture_key = \"x\"\nplayfield_rotation = 90\n");
    assert!(
        l.warnings
            .iter()
            .any(|w| matches!(w, ConfigWarning::UnknownKey(k) if k == "cabinet.future_key")),
        "{:?}",
        l.warnings
    );
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("future_key = \"x\""), "{text}");
    assert!(text.contains("playfield_rotation = 90"), "{text}");
}

/// Requirement 7 / #508: the existing config fixtures load and re-save
/// byte-identically (no `[cabinet]` appears).
#[test]
fn impl_cabinet_fixtures_byte_identical() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut n = 0;
    for name in [
        "kp211_golden_default.toml",
        "kp211_golden_dualstage.toml",
        "kp211_golden_messy.toml",
        "kp211_golden_populated.toml",
    ] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let l = AppConfig::from_toml_str(&text);
        let out = l.config.to_toml_string().unwrap();
        assert_eq!(out, text, "{name}");
        assert!(!out.contains("[cabinet]"));
        n += 1;
    }
    assert_eq!(n, 4);
}

/// CONTRACTS E: cabinet (multi-monitor) mode with the default Standard
/// gives Cabinet; any other choice wins; single mode never changes it.
#[test]
fn impl_cabinet_effective_camera_preset() {
    for p in CameraPreset::ALL {
        let multi = CabinetConfig::effective_camera_preset(DisplayMode::Multi, p);
        let single = CabinetConfig::effective_camera_preset(DisplayMode::Single, p);
        assert_eq!(single, p);
        if p == CameraPreset::Standard {
            assert_eq!(multi, CameraPreset::Cabinet);
        } else {
            assert_eq!(multi, p);
        }
    }
}

/// Requirement 7: the camera helpers: eye, rotation, panel size order
/// (entered, then reported, then none) and the rig they configure.
#[test]
fn impl_cabinet_camera_helpers() {
    let mut c = CabinetConfig {
        playfield_rotation: 270,
        eye_x_m: 0.1,
        eye_y_m: -0.2,
        eye_z_m: 0.9,
        ..CabinetConfig::default()
    };
    assert_eq!(
        c.camera_params(),
        CabinetCameraParams {
            eye_table_m: [0.1, -0.2, 0.9],
            rotation: ScreenRotation::Deg270
        }
    );
    assert_eq!(c.panel_mm(None), None);
    assert_eq!(c.panel_mm(Some([530.0, 940.0])), Some([530.0, 940.0]));
    assert_eq!(c.panel_mm(Some([0.0, 940.0])), None, "unknown reported");
    assert_eq!(
        c.panel_mm(Some([10.0, 940.0])),
        None,
        "implausible reported"
    );
    c.panel_width_mm = 600.0;
    assert_eq!(
        c.panel_mm(Some([530.0, 940.0])),
        Some([530.0, 940.0]),
        "one side only"
    );
    c.panel_height_mm = 1000.0;
    assert_eq!(c.entered_panel_mm(), Some([600.0, 1000.0]));
    assert_eq!(
        c.panel_mm(Some([530.0, 940.0])),
        Some([600.0, 1000.0]),
        "entered wins"
    );
    c.playfield_mirror = true;
    let frame = pin_app::orchestrator::MachineFrame::from_table(
        ([0.0, 0.0], [0.52, 1.07]),
        6.5,
        &pin_core::schema::cabinet::CabinetGeometry::default_preset().unwrap(),
    );
    let mut rig = CameraRig::new(frame, pin_app::orchestrator::CameraPreset::Cabinet, 0.5);
    c.apply_to_rig(&mut rig, None);
    assert_eq!(rig.cabinet(), c.camera_params());
    let p = rig.cabinet_panel().unwrap();
    assert!((p.width_m - 0.6).abs() < 1e-6 && (p.height_m - 1.0).abs() < 1e-6);
    assert!(rig.cabinet_mirror());
}

proptest! {
    #[test]
    fn impl_cabinet_camera_converts_both_panel_dimensions_from_mm(
        width in 50.0f32..=5000.0,
        height in 50.0f32..=5000.0,
        too_small in -5000.0f32..50.0,
        too_large in 5000.0f32.next_up()..=10000.0,
    ) {
        use pin_app::orchestrator::CabinetPanel;

        let probes = [
            too_small, -1.0, 0.0, 50.0f32.next_down(), 50.0, 50.0f32.next_up(),
            5000.0f32.next_down(), 5000.0, 5000.0f32.next_up(), too_large,
            f32::NAN, f32::NEG_INFINITY, f32::INFINITY,
        ];
        // Keep the opposite side valid when probing either boundary.
        let edges = probes.into_iter().flat_map(|v| [[v, height], [width, v]]);
        let pairs = [[width, height], [530.25, 940.75], [too_small, too_large]];
        for mm in pairs.into_iter().chain(edges) {
            let valid = mm.iter().all(|v| (50.0..=5000.0).contains(v));
            for (source, panel) in [
                ("CabinetPanel", CabinetPanel::from_mm(mm)),
                ("CameraRig", CameraRig::panel_from_mm(mm)),
            ] {
                prop_assert_eq!(panel.is_some(), valid, "{} with {:?} mm", source, mm);
                if let Some(p) = panel {
                    for (metres, side) in [p.width_m, p.height_m].into_iter().zip(mm) {
                        prop_assert!((0.05..=5.0).contains(&metres), "{} gave {} m", source, metres);
                        // Conversion back to mm is exact in f64. One f32 epsilon
                        // covers rounding the reciprocal and the product.
                        let error = (f64::from(metres) * 1000.0 - f64::from(side)).abs();
                        prop_assert!(
                            error <= f64::from(f32::EPSILON) * f64::from(side),
                            "{} with {:?} mm converted {} mm to {} m", source, mm, side, metres
                        );
                    }
                }
            }
        }
    }
}

/// Requirement 7: transforms per role and the preset / suggestion writers.
#[test]
fn impl_cabinet_transforms_presets_and_suggestion() {
    let mut c = CabinetConfig::default();
    let t = RoleTransform {
        rotation: Rotation::Deg180,
        mirror: true,
    };
    for role in [
        SurfaceRole::Playfield,
        SurfaceRole::Backglass,
        SurfaceRole::Score,
    ] {
        c.set_transform(role, t);
        assert_eq!(c.transform(role), t);
        assert_eq!(c.rotation(role), Rotation::Deg180);
        assert!(c.mirror(role));
    }
    c.apply_preset("cabinet2_landscape");
    assert_eq!(c.layout, "cabinet2_landscape");
    assert_eq!(c.rotation(SurfaceRole::Playfield), Rotation::Deg90);
    assert!(!c.mirror(SurfaceRole::Backglass));
    c.apply_preset("nonsense");
    assert_eq!(c.layout, "cabinet2_landscape");
    c.apply_preset("custom");
    assert_eq!(c.layout, "custom");
    assert_eq!(c.rotation(SurfaceRole::Playfield), Rotation::Deg90);
    let choices = CabinetConfig::layout_choices();
    assert_eq!(choices.len(), 6);
    assert_eq!(choices[5], "custom");

    let reports = [
        DisplayReport {
            info: info(0, 0, 0, 1280, 1024),
            physical_mm: None,
        },
        DisplayReport {
            info: info(1, 1280, 0, 3840, 2160),
            physical_mm: None,
        },
        DisplayReport {
            info: info(2, 5120, 0, 1920, 480),
            physical_mm: None,
        },
    ];
    let s = suggest_layout(&reports).unwrap();
    let mut cfg = AppConfig::default();
    CabinetConfig::apply_suggestion(&mut cfg, &s);
    assert_eq!(cfg.display_mode, DisplayMode::Multi);
    assert_eq!(cfg.playfield_display, 1);
    assert_eq!(cfg.backglass_display, Some(0));
    assert_eq!(cfg.score_display_monitor, Some(2));
    assert_eq!(cfg.cabinet.layout, "cabinet3_landscape");
    assert_eq!(cfg.cabinet.playfield_rotation, 90);
    assert_eq!(cfg.topology_mode(), s.topology_mode());
    // The single preset writes single mode.
    let one = suggest_layout(&reports[..1]).unwrap();
    CabinetConfig::apply_suggestion(&mut cfg, &one);
    assert_eq!(cfg.display_mode, DisplayMode::Single);
    assert_eq!(cfg.backglass_display, None);
    assert_eq!(cfg.cabinet.layout, "single");
}

fn info(index: usize, x: i32, y: i32, w: u32, h: u32) -> DisplayInfo {
    DisplayInfo {
        index,
        bounds: Rect::new(x, y, w, h),
        refresh_hz: 60.0,
        content_scale: 1.0,
    }
}

/// Requirement 4 via the config: the start-up plan of a multi-monitor
/// config carries each role's transform and equals `topology_mode`'s
/// windows; single mode is unchanged.
#[test]
fn impl_cabinet_config_plan_carries_transforms() {
    let displays = [
        info(0, 0, 0, 1080, 1920),
        info(1, 1080, 0, 1280, 1024),
        info(2, 2360, 0, 1280, 320),
    ];
    let mut cfg = AppConfig::from_toml_str(
        "display_mode = \"multi\"\nplayfield_display = 0\nbackglass_display = 1\n\
         score_display_monitor = 2\n[cabinet]\nplayfield_rotation = 90\n\
         backglass_rotation = 180\nscore_mirror = true\n",
    )
    .config;
    let plan = CabinetConfig::plan(&cfg, &displays).unwrap();
    let reference = plan_topology(&displays, &cfg.topology_mode()).unwrap();
    assert_eq!(plan.windows.len(), 3);
    for (a, b) in plan.windows.iter().zip(&reference.windows) {
        assert_eq!((a.bounds, &a.viewports), (b.bounds, &b.viewports));
    }
    let t: Vec<_> = plan
        .windows
        .iter()
        .map(|w| (w.transform.rotation.degrees(), w.transform.mirror))
        .collect();
    assert_eq!(t, [(90, false), (180, false), (0, true)]);
    cfg.display_mode = DisplayMode::Single;
    let single = CabinetConfig::plan(&cfg, &displays).unwrap();
    assert!(matches!(
        cfg.topology_mode(),
        TopologyMode::SingleMonitor { .. }
    ));
    assert_eq!(
        single,
        plan_topology(&displays, &cfg.topology_mode()).unwrap()
    );
}

/// Requirement 9: the cabinet setting applies live and is listed.
#[test]
fn impl_cabinet_setting_is_live() {
    assert!(AppSetting::ALL.contains(&AppSetting::Cabinet));
    assert_eq!(AppSetting::Cabinet.timing(), ApplyTiming::Live);
    let old = AppConfig::default();
    let mut new = old.clone();
    new.cabinet.backglass_rotation = 90;
    assert_eq!(changed_settings(&old, &new), [AppSetting::Cabinet]);
    let mut unknown = old.clone();
    unknown
        .cabinet
        .extra
        .insert("x".into(), toml::Value::Integer(1));
    assert_eq!(changed_settings(&old, &unknown), []);
}

fn any_value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|v| v.to_string()),
        any::<f64>().prop_map(|v| if v.is_finite() {
            format!("{v:?}")
        } else {
            "nan".to_owned()
        }),
        any::<bool>().prop_map(|v| v.to_string()),
        "[a-z_0-9]{0,8}".prop_map(|s| format!("\"{s}\"")),
        Just("[]".to_owned()),
        Just("{}".to_owned()),
        Just("90".to_owned()),
        Just("530.0".to_owned()),
    ]
}

fn any_key() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("layout"),
        Just("playfield_rotation"),
        Just("backglass_rotation"),
        Just("score_rotation"),
        Just("playfield_mirror"),
        Just("backglass_mirror"),
        Just("score_mirror"),
        Just("panel_width_mm"),
        Just("panel_height_mm"),
        Just("eye_x_m"),
        Just("eye_y_m"),
        Just("eye_z_m"),
        Just("unknown_key"),
    ]
    .prop_map(str::to_owned)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// R11: random `[cabinet]` tables and random bytes never panic; the
    /// result is always sanitised (valid rotations, sizes and eye) and
    /// re-saves to a file that loads to the same settings.
    #[test]
    fn impl_cabinet_random_tables_and_bytes(
        entries in proptest::collection::vec((any_key(), any_value()), 0..10),
        bytes in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        let mut text = String::from("[cabinet]\n");
        let mut seen = std::collections::BTreeSet::new();
        for (k, v) in &entries {
            if seen.insert(k.clone()) {
                text.push_str(&format!("{k} = {v}\n"));
            }
        }
        let l = AppConfig::from_toml_bytes(text.as_bytes());
        let c = &l.config.cabinet;
        for d in [c.playfield_rotation, c.backglass_rotation, c.score_rotation] {
            prop_assert!(Rotation::from_degrees(d).is_some());
        }
        for v in [c.panel_width_mm, c.panel_height_mm] {
            prop_assert!(v == 0.0 || (50.0..=5000.0).contains(&v));
        }
        prop_assert!(c.eye_z_m >= 0.05 && c.eye_z_m <= 10.0);
        prop_assert!(c.eye_x_m.abs() <= 10.0 && c.eye_y_m.abs() <= 10.0);
        let out = l.config.to_toml_string().unwrap();
        let back = AppConfig::from_toml_str(&out);
        prop_assert_eq!(&back.config.cabinet.layout, &c.layout);
        prop_assert_eq!(back.config.cabinet.transform(SurfaceRole::Score), c.transform(SurfaceRole::Score));
        let mut raw = text.into_bytes();
        raw.extend_from_slice(&bytes);
        let _ = AppConfig::from_toml_bytes(&raw);
        let _ = AppConfig::from_toml_bytes(&bytes);
    }
}
