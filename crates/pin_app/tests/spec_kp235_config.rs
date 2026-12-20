//! #532 KP-235 independent spec tests, item 2: persistence and migration of
//! the render quality, the menu row and the software-adapter warning
//! (GPU-free; no sleeping, no wall-clock assertions). Written from the
//! unit's brief alone (black box).
//!
//! Requirements covered (each test's doc comment names its own): "Saved
//! settings migration" (saved `low`, `medium` and `high` migrate to the new
//! presets of the same names), the saved Custom form (integers, bools and
//! strings only), invalid values (R11: bounded random bytes never panic),
//! the menu's quality row, and "Software-adapter warns once".

use pin_app::ui::config::{AppConfig, ConfigWarning};
use pin_app::ui::{MenuInput, MenuState, Panel, SettingRow};
use pin_render::gpu::wgpu::{self, Backend, DeviceType};
use pin_render::gpu::{LeanQuality, lean_quality_for};
use pin_render::pbr::ShadowFilter;
use pin_render::post::{AaMode, QualitySettings, RenderQuality, Upscaler};
use proptest::prelude::*;

/// Other keys of a realistic file, kept intact around a bad quality value.
const OTHER_KEYS: &str = "shadows = true\nwireframe = true\ncamera_fov_deg = 41.5\n\
                          [graphics.trails]\nenabled = true\nlength_ms = 400\n";

fn load(text: &str) -> pin_app::ui::config::ConfigLoad {
    AppConfig::from_toml_str(text)
}

fn quality_line(value: &str) -> String {
    format!("render_quality = {value}\n")
}

/// A file with `render_quality = value` before the other keys.
fn with_others(value: &str) -> String {
    format!("{}{OTHER_KEYS}", quality_line(value))
}

fn mentions_quality(w: &ConfigWarning) -> bool {
    match w {
        ConfigWarning::InvalidValue { key, .. } => key.contains("render_quality"),
        other => other.to_string().contains("render_quality"),
    }
}

/// Saved settings migration: saved `low`, `medium` and `high` load with no
/// warning as the new presets of the same names; `minimum` and `ultra` load
/// too; every preset saves and reloads exactly.
#[test]
fn kp235_saved_settings_migration() {
    for (name, want) in [
        ("low", RenderQuality::Low),
        ("medium", RenderQuality::Medium),
        ("high", RenderQuality::High),
        ("minimum", RenderQuality::Minimum),
        ("ultra", RenderQuality::Ultra),
    ] {
        let l = load(&quality_line(&format!("\"{name}\"")));
        assert_eq!(l.warnings, [], "{name}");
        assert_eq!(l.config.render_quality, Some(want), "{name}");
    }
    for q in RenderQuality::ALL {
        let c = AppConfig {
            render_quality: Some(q),
            ..AppConfig::default()
        };
        let text = toml::to_string(&c).expect("serialise");
        let doc: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(
            doc.get("render_quality"),
            Some(&toml::Value::String(q.config_name().into())),
            "{q:?} is saved as its bare lowercase name"
        );
        let back = load(&text);
        assert_eq!(back.warnings, [], "{q:?}");
        assert_eq!(back.config, c, "{q:?} round trip");
        // The app's own writer agrees.
        let back = load(&c.to_toml_string().unwrap());
        assert_eq!(back.config.render_quality, Some(q));
    }
    // No key: Automatic (None), as today.
    assert_eq!(load("").config.render_quality, None);
}

/// A Custom value on the 5 % / 1 % grid, different from every preset.
fn grid_custom() -> QualitySettings {
    let mut s = RenderQuality::Medium.settings();
    s.render_scale = 70.0 / 100.0;
    s.upscale.upscaler = Upscaler::Bilinear;
    s.upscale.sharpness = 40.0 / 100.0;
    s.post.aa = AaMode::Msaa2;
    s.shadows.enabled = true;
    s.shadows.filter = ShadowFilter::Hard;
    s.shadows.map_size = 512;
    s.shadows.contact_shadows = false;
    s.post.bloom.enabled = false;
    s.post.bloom.max_levels = 3;
    s.post.motion_blur.enabled = false;
    s.post.motion_blur.samples = 4;
    s.probe_captures = true;
    s.ray_query = true;
    s.texture_cap = 1024;
    s.display_cap = 256;
    s.anisotropy = 8;
    s.trail_max_length_ms = 400;
    s
}

/// Every leaf of a TOML value is an integer, a bool or a string.
fn assert_no_floats(v: &toml::Value, path: &str) {
    match v {
        toml::Value::Integer(_) | toml::Value::Boolean(_) | toml::Value::String(_) => {}
        toml::Value::Table(t) => {
            for (k, x) in t {
                assert_no_floats(x, &format!("{path}.{k}"));
            }
        }
        toml::Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                assert_no_floats(x, &format!("{path}[{i}]"));
            }
        }
        other => panic!("{path} is saved as {other:?} (only integers, bools, strings)"),
    }
}

/// Custom quality settings: a Custom value on the 5 % / 1 % grid round-trips
/// exactly through `toml::to_string` and reload, and its saved form holds
/// integers, bools and strings only (no floating-point number), with
/// `preset = "custom"`.
#[test]
fn kp235_custom_round_trip_integer_only() {
    let s = grid_custom();
    assert_eq!(s, s.sanitized(), "the test value is valid");
    let q = RenderQuality::Custom(s);
    assert_eq!(RenderQuality::matching(s), q, "the test value is no preset");
    let c = AppConfig {
        render_quality: Some(q),
        ..AppConfig::default()
    };
    let text = toml::to_string(&c).expect("serialise");
    println!("{text}");
    let doc: toml::Table = toml::from_str(&text).unwrap();
    let saved = doc.get("render_quality").expect("render_quality saved");
    assert_no_floats(saved, "render_quality");
    let t = saved.as_table().expect("Custom is a table");
    assert_eq!(t.get("preset").and_then(|v| v.as_str()), Some("custom"));
    for (key, want) in [
        ("render_scale_percent", 70),
        ("sharpness_percent", 40),
        ("shadow_map_size", 512),
        ("bloom_levels", 3),
        ("motion_blur_samples", 4),
        ("texture_cap", 1024),
        ("display_cap", 256),
        ("anisotropy", 8),
        ("trail_max_length_ms", 400),
    ] {
        assert_eq!(t.get(key).and_then(|v| v.as_integer()), Some(want), "{key}");
    }
    for (key, want) in [
        ("upscaler", "bilinear"),
        ("aa", "msaa2"),
        ("shadows", "hard"),
    ] {
        assert_eq!(t.get(key).and_then(|v| v.as_str()), Some(want), "{key}");
    }
    for (key, want) in [
        ("contact_shadows", false),
        ("bloom", false),
        ("motion_blur", false),
        ("probe_captures", true),
        ("ray_query", true),
    ] {
        assert_eq!(t.get(key).and_then(|v| v.as_bool()), Some(want), "{key}");
    }
    let back = load(&text);
    assert_eq!(back.warnings, []);
    assert_eq!(back.config.render_quality, Some(q));
    assert_eq!(back.config, c);
    // The app's own writer gives the same value back.
    let back = load(&c.to_toml_string().unwrap());
    assert_eq!(back.config.render_quality, Some(q));
}

/// Custom quality settings: the brief's example inline table loads with
/// every key applied.
#[test]
fn kp235_custom_inline_table_example_loads() {
    let text = quality_line(
        "{ preset = \"custom\", render_scale_percent = 70, upscaler = \"edge_adaptive\", \
         sharpness_percent = 25, aa = \"off\", shadows = \"pcf3x3\", shadow_map_size = 1024, \
         contact_shadows = true, bloom = true, bloom_levels = 4, motion_blur = true, \
         motion_blur_samples = 8, probe_captures = true, ray_query = false, texture_cap = 2048, \
         display_cap = 512, anisotropy = 1, trail_max_length_ms = 1000 }",
    );
    let l = load(&text);
    assert_eq!(l.warnings, []);
    let mut want = RenderQuality::Medium.settings();
    want.render_scale = 0.7;
    want.upscale.upscaler = Upscaler::EdgeAdaptive;
    want.upscale.sharpness = 0.25;
    want.post.aa = AaMode::Off;
    want.shadows.enabled = true;
    want.shadows.filter = ShadowFilter::Pcf3x3;
    want.shadows.map_size = 1024;
    want.shadows.contact_shadows = true;
    want.post.bloom.enabled = true;
    want.post.bloom.max_levels = 4;
    want.post.motion_blur.enabled = true;
    want.post.motion_blur.samples = 8;
    want.probe_captures = true;
    want.ray_query = false;
    want.texture_cap = 2048;
    want.display_cap = 512;
    want.anisotropy = 1;
    want.trail_max_length_ms = 1000;
    assert_eq!(l.config.render_quality, Some(RenderQuality::Custom(want)));
    // `shadows = "off"` disables shadows.
    let l = load(&quality_line("{ preset = \"custom\", shadows = \"off\" }"));
    match l.config.render_quality {
        Some(RenderQuality::Custom(s)) => assert!(!s.shadows.enabled),
        other => panic!("{other:?}"),
    }
    // Every AA name.
    for (name, mode) in [
        ("off", AaMode::Off),
        ("post_aa", AaMode::PostAa),
        ("msaa2", AaMode::Msaa2),
        ("msaa4", AaMode::Msaa4),
        ("msaa8", AaMode::Msaa8),
    ] {
        let l = load(&quality_line(&format!(
            "{{ preset = \"custom\", aa = \"{name}\" }}"
        )));
        assert_eq!(l.warnings, [], "{name}");
        match l.config.render_quality {
            Some(RenderQuality::Custom(s)) => assert_eq!(s.post.aa, mode, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// Custom quality settings: an out-of-range Custom is clamped to the
/// `sanitized()` values; a bare "custom" loads as Custom(Medium); missing
/// keys take the Medium preset's values.
#[test]
fn kp235_custom_clamped_bare_and_missing_keys() {
    let l = load(&quality_line(
        "{ preset = \"custom\", render_scale_percent = 10, sharpness_percent = 500, \
         shadow_map_size = 100000, bloom_levels = 99, motion_blur_samples = 0, \
         texture_cap = 1, display_cap = 999999, anisotropy = 3, trail_max_length_ms = 5 }",
    ));
    let mut raw = RenderQuality::Medium.settings();
    raw.render_scale = 10.0 / 100.0;
    raw.upscale.sharpness = 500.0 / 100.0;
    raw.shadows.map_size = 100_000;
    raw.post.bloom.max_levels = 99;
    raw.post.motion_blur.samples = 0;
    raw.texture_cap = 1;
    raw.display_cap = 999_999;
    raw.anisotropy = 3;
    raw.trail_max_length_ms = 5;
    let want = raw.sanitized();
    assert_eq!(want.render_scale, 0.5);
    assert_eq!(want.anisotropy, 2);
    assert_eq!(
        l.config.render_quality,
        Some(RenderQuality::Custom(want)),
        "warnings: {:?}",
        l.warnings
    );

    let l = load(&quality_line("\"custom\""));
    assert_eq!(
        l.config.render_quality,
        Some(RenderQuality::Custom(RenderQuality::Medium.settings()))
    );

    let l = load(&quality_line("{ preset = \"custom\", texture_cap = 1024 }"));
    assert_eq!(l.warnings, []);
    let mut want = RenderQuality::Medium.settings();
    want.texture_cap = 1024;
    assert_eq!(l.config.render_quality, Some(RenderQuality::Custom(want)));

    let l = load(&quality_line("{ preset = \"custom\" }"));
    assert_eq!(l.warnings, []);
    assert_eq!(
        l.config.render_quality,
        Some(RenderQuality::Custom(RenderQuality::Medium.settings()))
    );
}

/// The settings a file without a quality key gives (the reference for
/// "every other key intact").
fn others_only() -> AppConfig {
    let l = load(OTHER_KEYS);
    assert_eq!(l.warnings, [], "the other keys are valid");
    assert!(l.config.shadows && l.config.wireframe && l.config.graphics.trails.enabled);
    l.config
}

/// Invalid values (R11): an unknown preset name, a wrong type (integer,
/// float, bool, array) and a Custom table with a wrong-typed or unknown
/// field each cost only the `render_quality` key: every other key is
/// intact, `render_quality` ends at today's default (None), and a warning
/// names it.
#[test]
fn kp235_invalid_values_cost_only_that_key() {
    let reference = others_only();
    for bad in [
        "\"ultra-plus\"",
        "\"\"",
        "7",
        "1.5",
        "true",
        "[\"low\", \"high\"]",
        "{ preset = \"custom\", texture_cap = \"big\" }",
        "{ preset = \"custom\", render_scale_percent = 70.5 }",
        "{ preset = \"custom\", aa = \"msaa16\" }",
        "{ preset = \"custom\", shadows = 3 }",
        "{ preset = \"custom\", bloom = \"yes\" }",
        "{ preset = \"turbo\" }",
        "{ preset = 5 }",
    ] {
        let l = load(&with_others(bad));
        assert_eq!(l.config.render_quality, None, "{bad}");
        assert!(
            l.warnings.iter().any(mentions_quality),
            "{bad}: no warning about render_quality: {:?}",
            l.warnings
        );
        assert!(
            !l.warnings
                .iter()
                .any(|w| matches!(w, ConfigWarning::Corrupt(_))),
            "{bad}: the whole file was dropped: {:?}",
            l.warnings
        );
        assert_eq!(l.config, reference, "{bad}: another key changed");
    }
}

/// The value of `render_quality` as a TOML literal for `s`.
fn toml_string_literal(s: &str) -> String {
    toml::Value::String(s.to_owned()).to_string()
}

fn custom_table_strategy() -> impl Strategy<Value = String> {
    let int = prop_oneof![any::<i64>(), -10i64..20_000, Just(i64::MIN), Just(i64::MAX)];
    let name = proptest::sample::select(vec![
        "off",
        "hard",
        "pcf3x3",
        "pcf5x5",
        "post_aa",
        "msaa2",
        "msaa4",
        "msaa8",
        "msaa16",
        "bilinear",
        "edge_adaptive",
        "",
    ]);
    (
        proptest::collection::vec(int, 10),
        proptest::collection::vec(any::<bool>(), 5),
        proptest::collection::vec(name, 3),
    )
        .prop_map(|(i, b, n)| {
            format!(
                "{{ preset = \"custom\", render_scale_percent = {}, sharpness_percent = {}, \
                 shadow_map_size = {}, bloom_levels = {}, motion_blur_samples = {}, \
                 texture_cap = {}, display_cap = {}, anisotropy = {}, \
                 trail_max_length_ms = {}, contact_shadows = {}, bloom = {}, \
                 motion_blur = {}, probe_captures = {}, ray_query = {}, shadows = \"{}\", \
                 aa = \"{}\", upscaler = \"{}\" }}",
                i[0],
                i[1],
                i[2],
                i[3],
                i[4],
                i[5],
                i[6],
                i[7],
                i[8],
                b[0],
                b[1],
                b[2],
                b[3],
                b[4],
                n[0],
                n[1],
                n[2]
            )
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// R11 bounded random bytes: any string as the `render_quality` value
    /// never panics; a known name loads it, anything else leaves the other
    /// keys intact with None.
    #[test]
    fn kp235_random_quality_strings_never_panic(s in "\\PC{0,40}") {
        let l = load(&with_others(&toml_string_literal(&s)));
        let known = RenderQuality::ALL.iter().any(|q| q.config_name() == s) || s == "custom";
        if !known {
            prop_assert_eq!(l.config.render_quality, None);
            prop_assert!(l.warnings.iter().any(mentions_quality));
            prop_assert_eq!(l.config, others_only());
        }
    }

    /// R11 bounded random bytes: arbitrary bytes as a whole file never
    /// panic, and the result serialises and reloads.
    #[test]
    fn kp235_random_file_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let text = String::from_utf8_lossy(&bytes);
        let l = load(&text);
        let again = load(&toml::to_string(&l.config).unwrap());
        prop_assert_eq!(again.config.render_quality, l.config.render_quality);
    }

    /// R11 bounded random bytes: random bytes appended after a valid quality
    /// key never panic.
    #[test]
    fn kp235_random_bytes_after_quality_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        let mut text = String::from("render_quality = { preset = \"custom\", ");
        text.push_str(&String::from_utf8_lossy(&bytes));
        let _ = load(&text);
    }

    /// Custom quality settings: any integer Custom table loads without
    /// panicking; a loaded Custom is already sanitized and round-trips.
    #[test]
    fn kp235_random_custom_tables(table in custom_table_strategy()) {
        let l = load(&quality_line(&table));
        match l.config.render_quality {
            Some(RenderQuality::Custom(s)) => {
                prop_assert_eq!(s, s.sanitized());
                let back = load(&toml::to_string(&l.config).unwrap());
                prop_assert_eq!(back.config.render_quality, Some(RenderQuality::Custom(s)));
            }
            None => prop_assert!(l.warnings.iter().any(mentions_quality)),
            other => prop_assert!(false, "a Custom table loaded as {:?}", other),
        }
    }
}

// ------------------------------------------------------------------ menu

/// A menu on the Display panel with the quality row focused.
fn on_quality_row(config: AppConfig) -> MenuState {
    let mut m = MenuState::new(config);
    m.apply(MenuInput::Toggle);
    m.apply(MenuInput::ShowPanel(Panel::Display));
    let row = m
        .display_rows()
        .iter()
        .position(|r| *r == SettingRow::RenderQuality)
        .expect("the Display panel has the quality row");
    m.apply(MenuInput::FocusRow(row + 1));
    assert_eq!(m.focused_setting(), Some(SettingRow::RenderQuality));
    m
}

/// The menu: from Automatic, stepping the quality row forward visits
/// Minimum, Low, Medium, High and Ultra (shown by their labels) and returns
/// to Automatic; the config saved after each step round-trips.
#[test]
fn kp235_menu_row_cycles_presets() {
    let mut m = on_quality_row(AppConfig::default());
    let row = SettingRow::RenderQuality;
    assert_eq!(m.setting_text(row), "Automatic");
    for preset in RenderQuality::ALL {
        m.apply(MenuInput::Right);
        assert_eq!(m.config().render_quality, Some(preset));
        assert_eq!(m.setting_text(row), preset.label());
        let saved = toml::to_string(m.config()).unwrap();
        let back = load(&saved);
        assert_eq!(back.warnings, [], "{preset:?}");
        assert_eq!(back.config.render_quality, Some(preset));
    }
    m.apply(MenuInput::Right);
    assert_eq!(m.config().render_quality, None);
    assert_eq!(m.setting_text(row), "Automatic");
    // And backwards from Automatic reaches Ultra first.
    m.apply(MenuInput::Left);
    assert_eq!(m.config().render_quality, Some(RenderQuality::Ultra));
}

/// The menu with a Custom value in the config: shown as "Custom", and
/// stepping either way does not panic and leaves a value that saves and
/// reloads.
#[test]
fn kp235_menu_row_with_custom_value() {
    for dir in [MenuInput::Right, MenuInput::Left] {
        let c = AppConfig {
            render_quality: Some(RenderQuality::Custom(grid_custom())),
            ..AppConfig::default()
        };
        let mut m = on_quality_row(c);
        assert_eq!(m.setting_text(SettingRow::RenderQuality), "Custom");
        for _ in 0..8 {
            m.apply(dir.clone());
            let q = m.config().render_quality;
            let back = load(&toml::to_string(m.config()).unwrap());
            assert_eq!(back.config.render_quality, q);
        }
    }
}

// ------------------------------------------------------- software adapter

fn info(name: &str, device_type: DeviceType) -> wgpu::AdapterInfo {
    wgpu::AdapterInfo {
        name: name.to_string(),
        vendor: 0x10de,
        device: 0x1234,
        device_type,
        device_pci_bus_id: String::new(),
        driver: "driver".to_string(),
        driver_info: "driver info".to_string(),
        backend: Backend::Vulkan,
        subgroup_min_size: 0,
        subgroup_max_size: 0,
        transient_saves_memory: None,
        limit_bucket: Default::default(),
    }
}

/// Software-adapter warns once: a CPU adapter warns exactly once and gets
/// the unchanged lean settings (MSAA 1, bloom, blur and probes off, scale
/// 0.5); other adapters never warn and get None.
#[test]
fn kp235_software_adapter_warns_once() {
    let mut msgs: Vec<String> = Vec::new();
    let r = lean_quality_for(
        &info("Software Rasterizer", DeviceType::Cpu),
        &mut |m: &str| msgs.push(m.to_owned()),
    );
    assert_eq!(r, Some(LeanQuality::lean()));
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    let l = LeanQuality::lean();
    assert_eq!(l.msaa_samples, 1);
    assert!(!l.bloom && !l.motion_blur && !l.probe_captures);
    assert_eq!(l.render_scale, 0.5);
    for t in [
        DeviceType::Other,
        DeviceType::IntegratedGpu,
        DeviceType::DiscreteGpu,
        DeviceType::VirtualGpu,
    ] {
        let mut n = 0;
        assert_eq!(lean_quality_for(&info("GPU", t), &mut |_| n += 1), None);
        assert_eq!(n, 0, "{t:?}");
    }
}
