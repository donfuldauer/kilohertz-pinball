//! #542 KP-245. Independent Cabinet preference, policy and sender oracles.
//! All active cases use an injected transport and a simulated monotonic clock.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs;
use std::io;
use std::net::UdpSocket;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, ThreadId};
use std::time::Duration;

use pin_app::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
use pin_app::feedback::{
    Binding, CabinetFeedback, FeedbackStatus, HARDWARE_STATUS, RelayBank, Transport,
};
use pin_app::orchestrator::TelemetryLink;
use pin_app::ui::config::{CabinetConfig, ConfigWarning};
use pin_app::ui::{
    AppConfig, MenuController, MenuInput, MenuShare, Panel, SettingRow, changed_settings, panels,
};
use pin_audio::telemetry::{Datagram, DatagramBatch, TelemetryEncoder, TelemetryState};
use pin_core::input::{CabinetInput, InputEvent};
use pin_core::schema::table::DofElementType;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use CabinetInput::{Action, Launch, LeftFlipper, LeftUpper, RightFlipper, RightUpper, Start};
use DofElementType::{E, G, L, S, W};
use DofSourceKind::{Coil, Gi, Lamp, Switch};
use FeedbackStatus::{
    Absent, Armed, Fault, InvalidBindings, NoBindings, NoMap, NoTelemetry, Off, Paused,
};
use SettingRow::{FeedbackEnabled, FeedbackOutput};

// Used only to detect a hung worker or loopback sender.
const HANG: Duration = Duration::from_secs(10);

struct PrivateFile(PathBuf);

impl PrivateFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("kp245-app-{}-{n}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir.join("config.toml")),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
        panic!("no private test path available");
    }

    fn load(&self) -> AppConfig {
        let loaded = AppConfig::load(&self.0);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        loaded.config
    }

    fn controller(&self) -> MenuController {
        let (menu, warnings) = MenuController::load(&self.0);
        assert!(warnings.is_empty(), "{warnings:?}");
        menu
    }

    // A directory in place of the target cannot be replaced with a file,
    // even by a user with permission to write the parent directory.
    fn block_save(&self) {
        fs::rename(&self.0, self.0.with_extension("saved")).unwrap();
        fs::create_dir(&self.0).unwrap();
    }

    fn restore(&self) {
        fs::remove_dir(&self.0).unwrap();
        fs::rename(self.0.with_extension("saved"), &self.0).unwrap();
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

fn preferences(keys: &[&str], enabled: bool) -> AppConfig {
    let mut app = AppConfig::default();
    app.cabinet.feedback_bindings = keys.iter().map(|s| (*s).to_owned()).collect();
    app.cabinet.feedback_enabled = enabled;
    app
}

fn saved(keys: &[&str], enabled: bool) -> CabinetConfig {
    let file = PrivateFile::new();
    let app = preferences(keys, enabled);
    app.save(&file.0).unwrap();
    let loaded = file.load();
    assert_eq!(loaded, app);
    loaded.cabinet
}

fn warns(warnings: &[ConfigWarning], name: &str) -> bool {
    warnings
        .iter()
        .any(|warning| matches!(warning, ConfigWarning::InvalidValue { key, .. } if key == name))
}

#[test]
fn a_old_files_defaults_unknown_data_and_limits_cannot_authorize_output() {
    let path = PrivateFile::new();
    let default = AppConfig::default();
    assert_eq!(path.load(), default);
    assert_eq!(default, preferences(&[], false));
    let bytes = default.to_toml_string().unwrap();
    assert!(!bytes.contains("[cabinet]"));
    assert!(!bytes.contains("feedback_"));
    for old in [
        "",
        "[telemetry]\nenabled=true\n[dof]\nenabled=true\n",
        "[cabinet]\nfeedback_enabled=false\nfeedback_bindings=[]\n",
    ] {
        let loaded = AppConfig::from_toml_str(old);
        assert!(loaded.warnings.is_empty(), "{old}");
        assert!(!loaded.config.cabinet.feedback_enabled);
        assert!(loaded.config.cabinet.feedback_bindings.is_empty());
        assert_eq!(loaded.config.to_toml_string().unwrap(), bytes);
    }
    let old = "[cabinet]\nplayfield_mirror=true\neye_z_m=0.83\n";
    let before = AppConfig::from_toml_str(old).config;
    let serialized = before.to_toml_string().unwrap();
    assert!(serialized.contains("playfield_mirror = true"));
    assert!(!serialized.contains("feedback_"));
    assert_eq!(
        AppConfig::from_toml_str(&serialized)
            .config
            .to_toml_string()
            .unwrap(),
        serialized
    );
    let input =
        format!("{old}feedback_bindings=['W0=8']\nrelease=2031-02-03T04:05:06Z\nfuture=nan\n");
    let loaded = AppConfig::from_toml_str(&input);
    assert_eq!(loaded.warnings.len(), 2);
    for key in ["cabinet.release", "cabinet.future"] {
        assert!(
            loaded
                .warnings
                .iter()
                .any(|w| matches!(w, ConfigWarning::UnknownKey(name) if name == key))
        );
    }
    assert!(!loaded.config.cabinet.feedback_enabled);
    assert_eq!(loaded.config.cabinet.feedback_bindings, ["W0=8"]);
    loaded.config.save(&path.0).unwrap();
    let text = fs::read_to_string(&path.0).unwrap();
    assert!(!text.contains("feedback_enabled"));
    // A standalone value and a complete TOML file use different parsers.
    let array: toml::Value = "['W0=8']".parse().unwrap();
    let document = "[cabinet]\nfeedback_enabled = true\nfeedback_bindings = ['W0=8']\n";
    assert!(document.parse::<toml::Value>().is_err());
    let known: toml::Value = toml::from_str(document).unwrap();
    assert_eq!(known["cabinet"]["feedback_enabled"].as_bool(), Some(true));
    assert_eq!(known["cabinet"]["feedback_bindings"], array);
    let value: toml::Value = toml::from_str(&text).unwrap();
    let cabinet = &value["cabinet"];
    assert_eq!(
        cabinet["release"].as_datetime().unwrap().to_string(),
        "2031-02-03T04:05:06Z"
    );
    assert!(cabinet["future"].as_float().unwrap().is_nan());
    assert_eq!(cabinet["feedback_bindings"][0].as_str(), Some("W0=8"));
    assert_eq!(cabinet["playfield_mirror"].as_bool(), Some(true));
    assert_eq!(
        AppConfig::load(&path.0).config.to_toml_string().unwrap(),
        text
    );

    let mut raw = b"[cabinet]\nfeedback_enabled=true\nfeedback_bindings=['S1=2']\n#".to_vec();
    raw.push(0xff);
    let invalid = AppConfig::from_toml_bytes(&raw);
    assert!(!invalid.warnings.is_empty());
    assert_eq!(invalid.config, default);
    raw.pop();
    raw.resize((1 << 20) + 1, b'x');
    fs::write(&path.0, &raw).unwrap();
    let oversized = AppConfig::load(&path.0);
    assert!(matches!(
        oversized.warnings.as_slice(),
        [ConfigWarning::TooLarge(1_048_577)]
    ));
    assert_eq!(oversized.config, default);
}

#[test]
fn a_invalid_known_values_reject_whole_list_preserve_good_neighbors_and_order() {
    let eight = [
        "S0=7", "S65535=1", "W0=2", "L0=3", "G0=8", "E0=4", "S1=6", "L65535=5",
    ];
    let loaded = saved(&eight, true);
    assert!(loaded.feedback_enabled);
    assert_eq!(loaded.feedback_bindings, eight);
    for list in [
        "false",
        "123",
        "'S1=1'",
        "['S1=1',3]",
        "['S1=1','S1=2']",
        "['S1=1','W1=1']",
        "['S1=1','W1=2','S2=3','W2=4','L0=5','G0=6','E0=7','L1=8','L2=9']",
        "['S1=1','']",
        "['S1=1','s2=3']",
        "['S1=1','X2=3']",
        "['S1=1','W=3']",
        "['S1=1','W02=3']",
        "['S1=1','W+2=3']",
        "['S1=1','W-2=3']",
        "['S1=1','W 2=3']",
        "['S1=1','W2=3 ']",
        "['S1=1','W2=0']",
        "['S1=1','W2=9']",
        "['S1=1','W2=03']",
        "['S1=1','W2==3']",
        "['S1=1','W2=+3']",
        "['S1=1','W2=3x']",
        "['S1=1','W２=3']",
        "['S1=1','W2=３']",
        "['S1=1','W65536=3']",
        "['S1=1','W18446744073709551616=3']",
    ] {
        let file = format!(
            "[cabinet]\nscore_mirror=true\nfeedback_enabled=true\nfeedback_bindings={list}"
        );
        let result = AppConfig::from_toml_str(&file);
        assert!(
            warns(&result.warnings, "cabinet.feedback_bindings"),
            "{list}"
        );
        assert!(!result.config.cabinet.feedback_enabled, "{list}");
        assert!(result.config.cabinet.feedback_bindings.is_empty(), "{list}");
        assert!(result.config.cabinet.score_mirror, "{list}");
    }
    for value in ["1", "'true'", "nan", "['yes']"] {
        let result = AppConfig::from_toml_str(&format!(
            "[cabinet]\nfeedback_bindings=['E0=8']\nfeedback_enabled={value}"
        ));
        assert!(warns(&result.warnings, "cabinet.feedback_enabled"));
        assert_eq!(result.config, preferences(&["E0=8"], false));
    }
    for suffix in ["", "feedback_bindings=[]"] {
        let result =
            AppConfig::from_toml_str(&format!("[cabinet]\nfeedback_enabled=true\n{suffix}"));
        assert_eq!(result.config, AppConfig::default());
    }
}

#[test]
fn a_bounded_bytes_and_structured_numeric_binding_properties() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 128,
            max_shrink_iters: 128,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[0x42; 32]),
    );
    runner
        .run(&prop::collection::vec(any::<u8>(), 0..513), |bytes| {
            let loaded = AppConfig::from_toml_bytes(&bytes);
            let cabinet = &loaded.config.cabinet;
            prop_assert!(cabinet.feedback_bindings.len() <= 8);
            prop_assert!(!cabinet.feedback_enabled || !cabinet.feedback_bindings.is_empty());
            Ok(())
        })
        .unwrap();
    let cases = (
        prop::sample::select(vec!["W", "S", "L", "G", "E", "w", "SG", "Ｗ", ""]),
        prop::sample::select(vec!["", "0", "+", "-"]),
        0_u32..=70_000,
        0_u8..=10,
        prop::sample::select(vec!["", " ", "=1", "x"]),
    );
    runner
        .run(&cases, |(kind, sign, number, channel, extra)| {
            let token = format!("{kind}{sign}{number}={channel}{extra}");
            let result = AppConfig::from_toml_str(&format!(
                "[cabinet]\nfeedback_enabled=true\nfeedback_bindings=['S0=1','{token}']"
            ));
            let good = matches!(kind, "S" | "W" | "L" | "G" | "E")
                && sign.is_empty()
                && number <= 65535
                && (2..=8).contains(&channel)
                && extra.is_empty()
                && (kind != "S" || number != 0);
            if good {
                prop_assert!(result.warnings.is_empty());
                prop_assert_eq!(result.config, preferences(&["S0=1", &token], true));
            } else {
                prop_assert!(warns(&result.warnings, "cabinet.feedback_bindings"));
                prop_assert_eq!(result.config, AppConfig::default());
            }
            Ok(())
        })
        .unwrap();
    runner
        .run(&(any::<u16>(), 1_u8..=8), |(number, channel)| {
            let tokens = [
                format!("S{number}={channel}"),
                format!("G{number}={}", 9 - channel),
            ];
            let app = preferences(&[&tokens[0], &tokens[1]], true);
            let serialized = app.to_toml_string().unwrap();
            let loaded = AppConfig::from_toml_str(&serialized);
            prop_assert!(loaded.warnings.is_empty());
            prop_assert_eq!(loaded.config, app);
            Ok(())
        })
        .unwrap();
}

fn entry(source: DofSourceKind, id: u16, kind: DofElementType, number: u16) -> DofMapEntry {
    DofMapEntry {
        source,
        id,
        name: format!("{source:?}_{id}"),
        element_type: kind,
        number,
    }
}

fn map() -> ResolvedDofMap {
    ResolvedDofMap {
        table_name: "Test".into(),
        rom_name: "test".into(),
        entries: vec![
            entry(Coil, 255, S, 1),
            entry(Switch, 0, W, 1),
            entry(Lamp, 255, L, 1),
            entry(Gi, 31, G, 65535),
            entry(Lamp, 255, E, 0),
        ],
    }
}

struct Controls {
    menu: MenuController,
    time: u64,
}

impl Controls {
    fn cabinet(file: &PrivateFile) -> Self {
        let mut controls = Self {
            menu: file.controller(),
            time: 0,
        };
        controls.menu.toggle(0, &mut |_| {});
        assert!(controls.menu.menu().is_open());
        assert_eq!(controls.menu.menu().panel(), Panel::Tables);
        assert_eq!(Panel::COUNT, 7);
        for label in [
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet",
        ] {
            controls.press(RightUpper);
            assert_eq!(controls.menu.menu().panel().label(), label);
        }
        assert_eq!(controls.menu.menu().panel(), Panel::Cabinet);
        assert_eq!(controls.menu.menu().focus(), 0);
        controls
    }

    fn press(&mut self, key: CabinetInput) {
        self.time += 1_000_000;
        self.menu
            .route(InputEvent::button(self.time, key, true), &mut |_| {});
        let menu = self.menu.menu();
        let snapshot = (menu.panel(), menu.focus(), self.menu.saves());
        let config = self.menu.config().clone();
        self.time += 1_000_000;
        self.menu
            .route(InputEvent::button(self.time, key, false), &mut |_| {});
        let menu = self.menu.menu();
        assert_eq!((menu.panel(), menu.focus(), self.menu.saves()), snapshot);
        assert_eq!(self.menu.config(), &config);
    }

    fn focus(&mut self, target: usize) {
        let here = self.menu.menu().focus();
        for _ in here..target {
            self.press(RightFlipper);
        }
        for _ in target..here {
            self.press(LeftFlipper);
        }
        assert_eq!(self.menu.menu().focus(), target);
    }

    fn text(&self, row: SettingRow) -> String {
        self.menu.menu().setting_text(row)
    }

    fn edit(&mut self, file: &PrivateFile, key: CabinetInput, bindings: &[&str], enabled: bool) {
        let count = self.menu.saves();
        self.press(key);
        let expected = preferences(bindings, enabled);
        assert_eq!(self.menu.config(), &expected);
        assert_eq!(self.menu.saves(), count + 1);
        assert!(self.menu.last_save_error().is_none());
        assert_eq!(self.menu.take_config_change(), Some(expected.clone()));
        assert_eq!(self.menu.take_config_change(), None);
        assert_eq!(file.load(), expected);
        assert_eq!(
            self.text(FeedbackEnabled),
            if enabled { "On" } else { "Off" }
        );
    }
}

#[test]
fn b_context_is_transient_publication_is_idempotent_and_labels_are_literal() {
    let file = PrivateFile::new();
    let mut ui = Controls::cabinet(&file);
    ui.focus(18);
    assert_eq!(ui.menu.menu().focused_setting(), Some(FeedbackEnabled));
    assert_eq!(FeedbackEnabled.label(), "USB feedback");
    assert_eq!(ui.text(FeedbackEnabled), "Off");
    for channel in 1..=8 {
        let row = FeedbackOutput(channel);
        ui.press(RightFlipper);
        assert_eq!(ui.menu.menu().focused_setting(), Some(row));
        assert_eq!(row.label(), format!("Output {channel}"));
        assert_eq!(ui.text(row), "Unbound");
    }
    ui.press(RightFlipper);
    assert_eq!(ui.menu.menu().focus(), 26);
    ui.press(Action);
    assert_eq!(ui.menu.menu().focus(), 0);
    ui.menu.apply(MenuInput::Down, ui.time + 1, &mut |_| {});
    assert_eq!(
        ui.menu.menu().focused_setting(),
        Some(SettingRow::CabinetSuggest)
    );
    ui.menu.apply(MenuInput::Down, ui.time + 2, &mut |_| {});
    assert_eq!(
        ui.menu.menu().focused_setting(),
        Some(SettingRow::CabinetLayout)
    );
    let share = MenuShare::new();
    ui.menu.set_share(share.clone());
    let _ = share.take();
    let _ = ui.menu.take_config_change();
    let cabinet = panels::panel_for(Panel::Cabinet);
    assert_eq!(cabinet.row_count(ui.menu.menu()), 26);
    assert_eq!(ui.menu.menu().row_count(), 27);
    let original = ui.menu.config().clone();
    for status in [
        NoBindings,
        Absent,
        Armed,
        Fault,
        Paused,
        NoMap,
        NoTelemetry,
        InvalidBindings,
        Off,
    ] {
        ui.menu.set_feedback_context(Some(&map()), status);
        let published = share
            .take()
            .unwrap_or_else(|| panic!("changed status must be published for {status:?}"));
        assert_eq!(published.config(), &original);
        assert_eq!(published.focus(), 2);
        assert_eq!(published.setting_text(FeedbackEnabled), "Off");
        ui.menu.set_feedback_context(Some(&map()), status);
        assert!(share.take().is_none());
        assert_eq!(ui.menu.take_config_change(), None);
        assert_eq!(ui.menu.saves(), 0);
        assert!(!file.0.exists());
    }
    let mut changed = map();
    changed.entries.reverse();
    ui.menu.set_feedback_context(Some(&changed), Off);
    assert!(share.take().is_some());
    ui.menu.set_feedback_context(Some(&changed), Off);
    assert!(share.take().is_none());
    assert_eq!(HARDWARE_STATUS, "unverified on hardware");
    ui.focus(19);
    ui.edit(&file, RightUpper, &["E0=1"], false);
    let presentation = AppConfig::from_toml_str(
        "[cabinet]\nplayfield_rotation=90\nplayfield_mirror=true\neye_z_m=1.0",
    )
    .config;
    let display = changed_settings(&original, &presentation);
    for changed in changed_settings(&original, ui.menu.config()) {
        assert!(!display.contains(&changed));
    }
}

#[test]
fn b_all_eight_channels_save_wrap_in_both_directions_and_require_explicit_consent() {
    let file = PrivateFile::new();
    let mut ui = Controls::cabinet(&file);
    let mut choices = map();
    choices.entries.extend([
        entry(Switch, 255, W, 2),
        entry(Gi, 0, G, 0),
        entry(Coil, 0, S, 0),
    ]);
    ui.menu.set_feedback_context(Some(&choices), Paused);
    ui.focus(18);
    ui.press(RightUpper);
    assert_eq!(ui.menu.saves(), 0);
    assert_eq!(ui.text(FeedbackEnabled), "Off");
    let bindings = [
        "S1=1", "W1=2", "L1=3", "G65535=4", "E0=5", "W2=6", "G0=7", "S0=8",
    ];
    for (index, token) in bindings.iter().enumerate() {
        ui.press(RightFlipper);
        ui.edit(&file, Start, &bindings[..=index], false);
        assert_eq!(
            ui.text(FeedbackOutput((index + 1) as u8)),
            token.split_once('=').unwrap().0
        );
    }
    ui.edit(&file, Launch, &bindings[..7], false);
    ui.edit(&file, LeftUpper, &bindings, false);
    ui.focus(18);
    ui.edit(&file, RightUpper, &bindings, true);
    ui.press(RightUpper);
    assert_eq!(ui.menu.saves(), 11);
    assert_eq!(ui.menu.take_config_change(), None);
    ui.edit(&file, LeftUpper, &bindings, false);
    ui.edit(&file, Start, &bindings, true);
    ui.edit(&file, Launch, &bindings, false);
    ui.menu.set_feedback_context(Some(&choices), NoTelemetry);
    ui.edit(&file, Start, &bindings, true);
    ui.focus(20);
    ui.edit(
        &file,
        RightUpper,
        &["S1=1", "L1=3", "G65535=4", "E0=5", "W2=6", "G0=7", "S0=8"],
        false,
    );
    ui.focus(19);
    let edited = ["W1=1", "L1=3", "G65535=4", "E0=5", "W2=6", "G0=7", "S0=8"];
    ui.edit(&file, RightUpper, &edited, false);
    let reopened = Controls::cabinet(&file);
    assert_eq!(reopened.text(FeedbackOutput(1)), "W1");
    assert_eq!(reopened.text(FeedbackOutput(2)), "Unbound");
    assert_eq!(reopened.text(FeedbackEnabled), "Off");
}

#[test]
fn b_stale_and_ambiguous_assignments_remain_visible_but_never_grant_consent() {
    for duplicate in [None, Some(0), Some(256)] {
        let file = PrivateFile::new();
        let original = preferences(&["S1=2", "E0=3"], false);
        original.save(&file.0).unwrap();
        let mut ui = Controls::cabinet(&file);
        ui.menu.set_feedback_context(Some(&map()), Off);
        let mut replacement = map();
        if let Some(id) = duplicate {
            replacement.entries.push(entry(Switch, id, S, 1));
        } else {
            replacement.entries.remove(0);
        }
        replacement.entries.extend([
            entry(Gi, 32, E, 9),
            entry(Switch, 256, E, 8),
            entry(Lamp, 256, E, 7),
            entry(Coil, 256, E, 6),
        ]);
        ui.menu
            .set_feedback_context(Some(&replacement), InvalidBindings);
        assert_eq!(ui.text(FeedbackOutput(2)), "S1");
        assert_eq!(ui.menu.config(), &original);
        ui.focus(18);
        ui.press(Start);
        assert_eq!(ui.menu.config(), &original);
        assert_eq!(ui.menu.saves(), 0);
        assert_eq!(file.load(), original);
        ui.focus(20);
        for _ in 0..=3 {
            ui.press(RightUpper);
            assert!(!ui.menu.config().cabinet.feedback_enabled);
            if ui.text(FeedbackOutput(2)) == "Unbound" {
                break;
            }
        }
        assert_eq!(ui.text(FeedbackOutput(2)), "Unbound");
        assert_eq!(file.load(), preferences(&["E0=3"], false));
        let _ = ui.menu.take_config_change();
        for token in ["W1=2", "L1=2", "G65535=2"] {
            ui.edit(&file, RightUpper, &["E0=3", token], false);
        }
        ui.edit(&file, RightUpper, &["E0=3"], false);
        ui.edit(&file, LeftUpper, &["E0=3", "G65535=2"], false);
        ui.menu.set_feedback_context(None, NoMap);
        assert_eq!(ui.text(FeedbackOutput(2)), "G65535");
        ui.edit(&file, LeftUpper, &["E0=3"], false);
        ui.focus(18);
        ui.press(RightUpper);
        assert_eq!(ui.text(FeedbackEnabled), "Off");
        assert_eq!(file.load(), preferences(&["E0=3"], false));
    }
}

#[test]
fn a_b_save_failure_needs_renewed_enable_and_does_not_rewrite_prior_consent() {
    let file = PrivateFile::new();
    let disabled = preferences(&["S1=1"], false);
    disabled.save(&file.0).unwrap();
    let mut ui = Controls::cabinet(&file);
    ui.menu.set_feedback_context(Some(&map()), Paused);
    ui.focus(18);
    file.block_save();
    ui.press(RightUpper);
    let assert_unconfirmed = |controller: &MenuController| {
        let reason = controller.last_save_error().expect("missing save error");
        assert!(!reason.trim().is_empty());
        assert!(!controller.config().cabinet.feedback_enabled);
        assert_eq!(controller.menu().setting_text(FeedbackEnabled), "Off");
    };
    assert_unconfirmed(&ui.menu);
    if let Some(change) = ui.menu.take_config_change() {
        assert!(!change.cabinet.feedback_enabled);
    }
    ui.menu.set_feedback_context(Some(&map()), Off);
    assert_unconfirmed(&ui.menu);
    file.restore();
    assert_eq!(file.load(), disabled);

    ui.focus(2);
    assert_eq!(
        ui.menu.menu().focused_setting(),
        Some(SettingRow::CabinetLayout)
    );
    let saves = ui.menu.saves();
    ui.press(RightUpper);
    assert_eq!(ui.menu.saves(), saves + 1);
    let unrelated = file.load();
    assert_ne!(unrelated, disabled);
    assert!(!unrelated.cabinet.feedback_enabled);
    assert_eq!(unrelated.cabinet.feedback_bindings, ["S1=1"]);
    assert_eq!(ui.menu.config(), &unrelated);
    assert_unconfirmed(&ui.menu);

    // The file is valid, but the controller must still report unconfirmed consent.
    let (reloaded, warnings) = MenuController::load(&file.0);
    let [ConfigWarning::InvalidValue { key, message }] = warnings.as_slice() else {
        panic!("expected one invalid consent warning, got {warnings:?}");
    };
    assert_eq!(key, "cabinet.feedback_enabled");
    assert!(!message.trim().is_empty());
    assert_eq!(reloaded.config(), &unrelated);
    assert_unconfirmed(&reloaded);

    ui.focus(18);
    ui.press(LeftUpper);
    assert_unconfirmed(&ui.menu);
    assert_eq!(ui.menu.config(), &unrelated);
    assert_eq!(file.load(), unrelated);

    let mut expected = unrelated;
    expected.cabinet.feedback_enabled = true;
    let saves = ui.menu.saves();
    ui.press(RightUpper);
    assert_eq!(ui.menu.saves(), saves + 1);
    let enabled = file.load();
    assert!(enabled.cabinet.feedback_enabled);
    assert_eq!(enabled, expected);
    assert_eq!(ui.menu.config(), &expected);
    assert_eq!(ui.text(FeedbackEnabled), "On");
    assert!(ui.menu.last_save_error().is_none());
    let recovered = file.controller();
    assert_eq!(recovered.config(), &expected);
    assert!(recovered.last_save_error().is_none());

    for row in [18, 19] {
        let mut ui = Controls::cabinet(&file);
        ui.menu.set_feedback_context(Some(&map()), Armed);
        ui.focus(row);
        file.block_save();
        ui.press(if row == 18 { LeftUpper } else { RightUpper });
        assert!(ui.menu.last_save_error().is_some());
        assert!(!ui.menu.config().cabinet.feedback_enabled);
        assert!(
            !ui.menu
                .take_config_change()
                .unwrap()
                .cabinet
                .feedback_enabled
        );
        file.restore();
        assert_eq!(file.load(), enabled);
        assert!(!ui.menu.config().cabinet.feedback_enabled);
    }
}

type Assignment = (DofElementType, u16, u8);

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Factory(Vec<Assignment>),
    Write([u8; 9]),
    Closed,
}

type Trace = (ThreadId, Event);

#[derive(Clone, Copy)]
enum Device {
    Bank(u8),
    Missing,
    OpenError,
    WriteError,
}

struct Mock {
    events: Sender<Trace>,
    fail_on: bool,
}

impl Transport for Mock {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        self.events
            .send((thread::current().id(), Event::Write(*report)))
            .unwrap();
        if self.fail_on && report[1] == 0xff {
            return Err(io::Error::other("injected mock write failure"));
        }
        Ok(())
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.events.send((thread::current().id(), Event::Closed));
    }
}

struct TraceReader {
    now: Arc<AtomicU64>,
    events: Receiver<Trace>,
    worker: Option<ThreadId>,
}

fn host(device: Device) -> (CabinetFeedback, TraceReader) {
    let (tx, events) = mpsc::channel();
    let now = Arc::new(AtomicU64::new(0));
    let clock = now.clone();
    let owner = CabinetFeedback::with_mock(
        move || Duration::from_millis(clock.load(Ordering::SeqCst)),
        move |bindings| {
            let keys = bindings
                .iter()
                .map(|b: &Binding| (b.element_type, b.number, b.channel))
                .collect();
            tx.send((thread::current().id(), Event::Factory(keys)))
                .unwrap();
            let channels = match device {
                Device::Bank(count) => count,
                Device::Missing => return Ok(None),
                Device::OpenError => return Err(io::Error::other("injected mock open failure")),
                Device::WriteError => 8,
            };
            let mock = Mock {
                events: tx.clone(),
                fail_on: matches!(device, Device::WriteError),
            };
            RelayBank::new(mock, channels, bindings).map(Some)
        },
    );
    (
        owner,
        TraceReader {
            now,
            events,
            worker: None,
        },
    )
}

fn report(channel: u8, on: bool) -> Event {
    Event::Write([0, if on { 0xff } else { 0xfd }, channel, 0, 0, 0, 0, 0, 0])
}

impl TraceReader {
    fn at(&self, elapsed_ms: u64) {
        assert!(self.now.fetch_max(elapsed_ms, Ordering::SeqCst) <= elapsed_ms);
    }

    fn factory(&mut self, ordered: &[Assignment]) {
        let (id, event) = self.events.recv_timeout(HANG).unwrap();
        assert_ne!(id, thread::current().id());
        assert_eq!(event, Event::Factory(ordered.to_vec()));
        self.worker = Some(id);
    }

    fn expect(&self, expected: Event) {
        let (id, event) = self.events.recv_timeout(HANG).unwrap();
        assert_eq!(Some(id), self.worker);
        assert_eq!(event, expected);
    }

    fn startup(&mut self, ordered: &[Assignment]) {
        self.factory(ordered);
        for &(_, _, channel) in ordered {
            self.expect(report(channel, false));
        }
    }

    fn shutdown(&self, channels: &[u8]) {
        for &channel in channels {
            self.expect(report(channel, false));
        }
        self.expect(Event::Closed);
    }

    // Use only after a synchronous decision, worker join or final marker.
    fn exhausted(&self) {
        assert!(self.events.try_recv().is_err());
    }
}

type Observation<'a> = &'a mut dyn FnMut(Option<&Datagram>, u64);

fn observe(tap: Observation<'_>, batch: &DatagramBatch) {
    for packet in batch.datagrams() {
        tap(Some(packet), 0);
    }
}

struct Stream {
    encoder: TelemetryEncoder,
    state: TelemetryState,
}

impl Stream {
    fn new(session: Option<u64>) -> Self {
        Self {
            encoder: session.map_or_else(TelemetryEncoder::new, TelemetryEncoder::with_session_id),
            state: TelemetryState::new(),
        }
    }

    fn frame(&mut self, tick: u64, full: bool) -> DatagramBatch {
        if full {
            self.encoder.force_full_state();
        }
        let mut out = DatagramBatch::new();
        self.encoder.encode_tick(tick, &self.state, &[], &mut out);
        assert_eq!(out.len(), if full { 5 } else { 1 });
        out
    }
}

#[test]
fn a_c_durable_opt_in_needs_a_real_link_a_map_valid_sources_and_unique_bindings() {
    let enabled = saved(&["W1=1"], true);
    let (mut owner, trace) = host(Device::Bank(8));
    assert_eq!(
        owner.attach(Some(map()), false, &enabled, false),
        NoTelemetry
    );
    assert_eq!(owner.service(&enabled, false), NoTelemetry);
    trace.exhausted();
    owner.stop().unwrap();

    let mut empty = map();
    empty.entries.clear();
    for missing in [None, Some(empty)] {
        let tap = owner.tap().unwrap();
        assert_eq!(owner.attach(missing, true, &enabled, false), NoMap);
        assert_eq!(owner.service(&enabled, false), NoMap);
        owner.stop().unwrap();
        trace.exhausted();
        drop(tap);
    }

    let mut missing = map();
    missing.entries.remove(1);
    let mut invalid_maps = vec![missing];
    for (source, id) in [(Coil, 0), (Switch, 256)] {
        let mut ambiguous = map();
        ambiguous.entries.push(entry(source, id, W, 1));
        invalid_maps.push(ambiguous);
    }
    for (source, id) in [(Switch, 256), (Coil, 256), (Lamp, 256), (Gi, 32)] {
        let mut invalid = map();
        invalid.entries[1] = entry(source, id, W, 1);
        invalid_maps.push(invalid);
    }
    for invalid in invalid_maps {
        let tap = owner.tap().unwrap();
        assert_eq!(
            owner.attach(Some(invalid), true, &enabled, false),
            InvalidBindings
        );
        assert_eq!(owner.service(&enabled, false), InvalidBindings);
        owner.stop().unwrap();
        trace.exhausted();
        drop(tap);
    }
    let tap = owner.tap().unwrap();
    let disabled = saved(&["W1=1"], false);
    assert_eq!(owner.attach(Some(map()), true, &disabled, false), Off);
    assert_eq!(owner.service(&enabled, true), Paused);
    let unbound = preferences(&[], true);
    assert_eq!(owner.service(&unbound.cabinet, false), NoBindings);
    for bad in [
        "W1=2", "L1=1", "G1=3", "S0=3", "W01=2", "W1=9", "S1=0", "S1=10", "G65536=3", "w1=2",
        "S-1=2", "2=2", "S1=２", "S1=2 ", "S1=+2", "E0=02",
    ] {
        let unsafe_config = preferences(&["W1=1", bad], true);
        assert_eq!(
            owner.service(&unsafe_config.cabinet, false),
            InvalidBindings,
            "{bad}"
        );
    }
    owner.stop().unwrap();
    trace.exhausted();
    drop(tap);
}

#[test]
fn c_absence_is_stable_and_setup_faults_latch_across_links_and_holds() {
    let enabled = saved(&["G65535=8"], true);
    let disabled = saved(&["G65535=8"], false);
    for device in [Device::Missing, Device::OpenError, Device::Bank(4)] {
        let (mut owner, mut trace) = host(device);
        let tap = owner.tap().unwrap();
        assert!(owner.tap().is_err());
        let status = if matches!(device, Device::Missing) {
            Absent
        } else {
            Fault
        };
        assert_eq!(owner.attach(Some(map()), true, &enabled, false), status);
        trace.factory(&[(G, 65535, 8)]);
        if matches!(device, Device::Bank(_)) {
            trace.expect(Event::Closed);
        }
        let mut display_change = enabled.clone();
        display_change.score_mirror = true;
        for preferences in [&enabled, &enabled, &display_change] {
            assert_eq!(owner.service(preferences, false), status);
        }
        trace.exhausted();
        if status == Fault {
            assert_eq!(owner.service(&disabled, true), Fault);
            assert!(owner.stop().is_err());
            assert!(owner.stop().is_err());
            drop(tap);
            if let Ok(next) = owner.tap() {
                assert_eq!(owner.attach(Some(map()), true, &enabled, false), Fault);
                drop(next);
            }
            assert_eq!(owner.attach(None, false, &disabled, true), Fault);
        } else {
            owner.stop().unwrap();
            owner.stop().unwrap();
            drop(tap);
        }
        trace.exhausted();
    }
}

#[test]
fn c_d1_d2_first_full_state_fans_out_in_packet_order_and_keeps_one_worker() {
    let enabled = saved(&["G65535=8", "E0=3", "W1=2", "S1=4", "L1=1"], true);
    let assignments = [(G, 65535, 8), (E, 0, 3), (W, 1, 2), (S, 1, 4), (L, 1, 1)];
    for version in [None, Some(u64::MAX - 1)] {
        let (mut owner, mut trace) = host(Device::Bank(8));
        let mut tap = owner.tap().unwrap();
        tap(None, 0);
        assert_eq!(owner.attach(Some(map()), true, &enabled, false), Armed);
        trace.startup(&assignments);
        assert!(owner.tap().is_err());
        assert_eq!(owner.service(&enabled, false), Armed);
        let mut display_change = enabled.clone();
        display_change.playfield_mirror = true;
        assert_eq!(owner.service(&display_change, false), Armed);
        let mut stream = Stream::new(version);
        stream.state.switches[0] = true;
        stream.state.coils[255] = true;
        stream.state.lamps[255] = 0.25;
        stream.state.gi[31] = 1.0;
        observe(&mut tap, &stream.frame(0, true));
        for channel in [2, 4, 1, 3, 8] {
            trace.expect(report(channel, true));
        }
        assert_eq!(owner.service(&enabled, false), Armed);
        owner.stop().unwrap();
        trace.shutdown(&[8, 3, 2, 4, 1]);
        owner.stop().unwrap();
        drop(tap);
        drop(owner);
        trace.exhausted();
    }
}

#[test]
fn c_d2_timer_cuts_a_silent_pulse_and_requires_an_edge_after_actual_off() {
    struct HeldFirst {
        mock: Mock,
        gate: Option<(Sender<()>, Receiver<()>)>,
    }

    impl Transport for HeldFirst {
        fn write(&mut self, bytes: &[u8; 9]) -> io::Result<()> {
            self.mock.write(bytes)?;
            if Event::Write(*bytes) == report(7, true)
                && let Some((entered, resume)) = self.gate.take()
            {
                entered.send(()).map_err(io::Error::other)?;
                resume.recv_timeout(HANG).map_err(io::Error::other)?;
            }
            Ok(())
        }
    }

    for hold_first in [false, true] {
        let enabled = saved(&["L1=7", "W1=2"], true);
        // The only delta changes Lamp 255. Put its unbound target before the ON we observe.
        let mut timer_map = map();
        timer_map.entries.swap(2, 4);
        let order: Vec<_> = timer_map
            .entries
            .iter()
            .map(|e| (e.source, e.id, e.element_type, e.number))
            .collect();
        assert!(matches!(
            order.as_slice(),
            [
                (Coil, 255, S, 1),
                (Switch, 0, W, 1),
                (Lamp, 255, E, 0),
                (Gi, 31, G, 65535),
                (Lamp, 255, L, 1),
            ]
        ));

        let (mut trace, mut owner, handshake) = if hold_first {
            let (entered, ready) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let gate = std::sync::Mutex::new(Some((entered, resume)));
            let (tx, events) = mpsc::channel();
            let now = Arc::new(AtomicU64::new(0));
            let clock = now.clone();
            let owner = CabinetFeedback::with_mock(
                move || Duration::from_millis(clock.load(Ordering::SeqCst)),
                move |bindings| {
                    let keys = bindings
                        .iter()
                        .map(|b: &Binding| (b.element_type, b.number, b.channel))
                        .collect();
                    tx.send((thread::current().id(), Event::Factory(keys)))
                        .map_err(io::Error::other)?;
                    let held = HeldFirst {
                        mock: Mock {
                            events: tx.clone(),
                            fail_on: false,
                        },
                        gate: gate.lock().unwrap().take(),
                    };
                    RelayBank::new(held, 8, bindings).map(Some)
                },
            );
            let trace = TraceReader {
                now,
                events,
                worker: None,
            };
            (trace, owner, Some((ready, release)))
        } else {
            let (owner, trace) = host(Device::Bank(8));
            (trace, owner, None)
        };
        let mut tap = owner.tap().unwrap();
        // Drop the sole release sender before tap and owner on any assertion failure.
        let (ready, release) = handshake.unzip();
        assert_eq!(owner.attach(Some(timer_map), true, &enabled, false), Armed);
        trace.startup(&[(L, 1, 7), (W, 1, 2)]);
        let mut stream = Stream::new(None);
        observe(&mut tap, &stream.frame(10, true));
        stream.state.lamps[255] = 0.2;
        observe(&mut tap, &stream.frame(11, false));
        trace.expect(report(7, true));
        if let Some(ready) = ready {
            ready.recv_timeout(HANG).unwrap();
        }
        trace.at(100);
        if let Some(release) = release {
            release.send(()).unwrap();
        }
        trace.expect(report(7, false));
        assert_eq!(owner.service(&enabled, false), Armed);
        trace.at(199);
        for (tick, level) in [(12, 0.0), (13, 0.8)] {
            stream.state.lamps[255] = level;
            observe(&mut tap, &stream.frame(tick, false));
        }
        stream.state.switches[0] = true;
        observe(&mut tap, &stream.frame(14, false));
        trace.expect(report(2, true));
        trace.at(200);
        for (tick, level) in [(15, 1.0), (16, 0.0), (17, 0.5)] {
            stream.state.lamps[255] = level;
            observe(&mut tap, &stream.frame(tick, false));
        }
        trace.expect(report(7, true));
        drop(owner);
        trace.shutdown(&[7, 2]);
        drop(tap);
        trace.exhausted();
    }
}

#[test]
fn b_c_paired_saved_edits_and_holds_retire_before_coalesced_settings_are_read() {
    let file = PrivateFile::new();
    let original = preferences(&["W1=2"], true);
    original.save(&file.0).unwrap();
    let mut ui = Controls::cabinet(&file);
    ui.menu.set_feedback_context(Some(&map()), Armed);
    ui.focus(18);
    let (mut owner, mut trace) = host(Device::Bank(8));
    let tap = owner.tap().unwrap();
    let settings = file.load().cabinet;
    assert_eq!(owner.attach(Some(map()), true, &settings, false), Armed);
    trace.startup(&[(W, 1, 2)]);
    for (key, enabled) in [(LeftUpper, false), (RightUpper, true)] {
        owner.stop().unwrap();
        if !enabled {
            trace.shutdown(&[2]);
        }
        ui.press(key);
        assert_eq!(file.load().cabinet.feedback_enabled, enabled);
    }
    assert_eq!(ui.menu.saves(), 2);
    assert_eq!(ui.menu.take_config_change(), Some(original.clone()));
    assert_eq!(ui.menu.take_config_change(), None);
    assert_eq!(owner.service(&file.load().cabinet, false), Armed);
    trace.startup(&[(W, 1, 2)]);
    // Retire the pending feed before each hold, even without a sender pass.
    for _ in 0..2 {
        owner.stop().unwrap();
        trace.shutdown(&[2]);
        for _ in 0..3 {
            assert_eq!(owner.service(&settings, true), Paused);
        }
        assert_eq!(owner.service(&settings, false), Armed);
        trace.startup(&[(W, 1, 2)]);
    }
    ui.focus(20);
    owner.stop().unwrap();
    trace.shutdown(&[2]);
    ui.press(RightUpper);
    let updated = file.load();
    assert_eq!(updated, preferences(&["L1=2"], false));
    assert_eq!(owner.service(&updated.cabinet, false), Off);
    ui.focus(18);
    owner.stop().unwrap();
    ui.press(Start);
    let committed = file.load();
    assert_eq!(committed, preferences(&["L1=2"], true));
    assert_eq!(owner.service(&committed.cabinet, false), Armed);
    trace.startup(&[(L, 1, 2)]);
    owner.stop().unwrap();
    trace.shutdown(&[2]);
    file.block_save();
    ui.press(LeftUpper);
    assert!(ui.menu.last_save_error().is_some());
    assert_eq!(owner.service(&ui.menu.config().cabinet, false), Off);
    file.restore();
    assert_eq!(file.load(), committed);
    drop(tap);
    owner.stop().unwrap();
    trace.exhausted();
}

#[test]
fn c_live_changes_discard_observation_then_drain_then_skip_stale_tail_and_mute_baseline() {
    let enabled = saved(&["W1=2", "S1=4", "L1=7"], true);
    let disabled = saved(&["W1=2", "S1=4", "L1=7"], false);
    let bindings = [(W, 1, 2), (S, 1, 4), (L, 1, 7)];
    for first_idle in [true, false] {
        let (mut owner, mut trace) = host(Device::Bank(8));
        let mut tap = owner.tap().unwrap();
        assert_eq!(owner.attach(Some(map()), true, &disabled, false), Off);
        tap(None, 0);
        assert_eq!(owner.service(&enabled, false), Armed);
        trace.startup(&bindings);
        let mut stream = Stream::new(Some(42));
        if first_idle {
            tap(None, 0);
        }
        observe(&mut tap, &stream.frame(10, true));
        stream.state.switches[0] = true;
        observe(&mut tap, &stream.frame(11, false));
        tap(None, 0);
        stream.state.lamps[255] = 0.25;
        let tail = stream.frame(12, true);
        for packet in &tail.datagrams()[1..] {
            tap(Some(packet), 0);
        }
        stream.state.switches[0] = false;
        observe(&mut tap, &stream.frame(13, false));
        stream.state.lamps[255] = 0.5;
        observe(&mut tap, &stream.frame(14, true));
        stream.state.lamps[255] = 0.75;
        observe(&mut tap, &stream.frame(15, false));
        stream.state.coils[255] = true;
        observe(&mut tap, &stream.frame(16, false));
        trace.expect(report(4, true));
        stream.state.lamps[255] = 0.0;
        observe(&mut tap, &stream.frame(17, false));
        stream.state.lamps[255] = 1.0;
        observe(&mut tap, &stream.frame(18, false));
        trace.expect(report(7, true));
        assert_eq!(owner.service(&enabled, false), Armed);
        assert_eq!(owner.service(&disabled, false), Off);
        trace.shutdown(&[2, 4, 7]);
        drop(tap);
        owner.stop().unwrap();
        trace.exhausted();
    }
}

#[test]
fn c_reentry_across_pause_and_links_uses_join_and_arrival_time_and_a_fresh_rise() {
    let enabled = saved(&["W1=2", "S1=4", "L1=7"], true);
    let bindings = [(W, 1, 2), (S, 1, 4), (L, 1, 7)];
    for replacement in [false, true] {
        let (mut owner, mut trace) = host(Device::Bank(8));
        let mut tap = owner.tap().unwrap();
        assert_eq!(owner.attach(Some(map()), true, &enabled, false), Armed);
        trace.startup(&bindings);
        let mut initial = Stream::new(None);
        initial.state.lamps[255] = 1.0;
        observe(&mut tap, &initial.frame(0, true));
        trace.expect(report(7, true));
        trace.at(50);
        owner.stop().unwrap();
        trace.shutdown(&[2, 4, 7]);
        owner.stop().unwrap();
        if replacement {
            drop(tap);
            tap = owner.tap().unwrap();
            assert_eq!(owner.attach(Some(map()), true, &enabled, false), Armed);
        } else {
            assert_eq!(owner.service(&enabled, true), Paused);
            assert_eq!(owner.service(&enabled, false), Armed);
            tap(None, 0);
            tap(None, 0);
        }
        trace.startup(&bindings);
        trace.at(149);
        let mut stream = Stream::new(if replacement { Some(12) } else { None });
        stream.state.lamps[255] = 0.25;
        observe(&mut tap, &stream.frame(1, true));
        stream.state.switches[0] = true;
        observe(&mut tap, &stream.frame(2, false));
        trace.at(150);
        stream.state.lamps[255] = 1.0;
        observe(&mut tap, &stream.frame(3, false));
        stream.state.coils[255] = true;
        observe(&mut tap, &stream.frame(4, false));
        trace.expect(report(4, true));
        stream.state.lamps[255] = 0.0;
        stream.state.switches[0] = false;
        observe(&mut tap, &stream.frame(5, false));
        stream.state.lamps[255] = 0.5;
        stream.state.switches[0] = true;
        observe(&mut tap, &stream.frame(6, false));
        trace.expect(report(2, true));
        trace.expect(report(7, true));
        assert_eq!(owner.service(&enabled, false), Armed);
        drop(owner);
        trace.shutdown(&[2, 4, 7]);
        drop(tap);
        trace.exhausted();
    }
}

#[test]
fn c_fault_latches_on_lost_tap_idle_loss_or_failed_write_even_without_more_packets() {
    let enabled = saved(&["W1=2", "S1=4"], true);
    for cause in ["disconnect", "loss", "write"] {
        let device = if cause == "write" {
            Device::WriteError
        } else {
            Device::Bank(4)
        };
        let (mut owner, mut trace) = host(device);
        let mut tap = owner.tap().unwrap();
        assert_eq!(owner.attach(Some(map()), true, &enabled, false), Armed);
        trace.startup(&[(W, 1, 2), (S, 1, 4)]);
        let mut stream = Stream::new(None);
        observe(&mut tap, &stream.frame(1, true));
        stream.state.switches[0] = true;
        stream.state.coils[255] = true;
        observe(&mut tap, &stream.frame(2, false));
        trace.expect(report(2, true));
        if cause != "write" {
            trace.expect(report(4, true));
        }
        let retained = if cause == "disconnect" {
            drop(tap);
            None
        } else {
            if cause == "loss" {
                tap(None, 1);
            }
            Some(tap)
        };
        trace.shutdown(&[2, 4]);
        assert_eq!(owner.service(&enabled, false), Fault);
        assert_eq!(owner.service(&enabled, true), Fault);
        assert!(owner.stop().is_err());
        drop(retained);
        assert!(owner.stop().is_err());
        assert_eq!(owner.attach(None, false, &enabled, true), Fault);
        trace.exhausted();
    }
}

#[test]
fn c_held_initial_decision_is_consumed_and_partial_reentry_cannot_fire() {
    let enabled = saved(&["W1=2"], true);
    let (mut owner, mut trace) = host(Device::Bank(4));
    let mut tap = owner.tap().unwrap();
    assert_eq!(owner.attach(Some(map()), true, &enabled, true), Paused);
    trace.exhausted();
    assert_eq!(owner.service(&enabled, false), Armed);
    trace.startup(&[(W, 1, 2)]);
    tap(None, 0);
    tap(None, 0);
    let mut stream = Stream::new(Some(99));
    stream.state.switches[0] = true;
    let full = stream.frame(5, true);
    for packet in &full.datagrams()[..4] {
        tap(Some(packet), 0);
    }
    tap(None, 1);
    trace.shutdown(&[2]);
    assert!(owner.stop().is_err());
    assert_eq!(owner.service(&enabled, false), Fault);
    drop(tap);
    trace.exhausted();
}

fn loopback() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(HANG)).unwrap();
    socket
}

fn receive(socket: &UdpSocket) -> Vec<u8> {
    let mut bytes = [0; 2048];
    let length = socket.recv(&mut bytes).unwrap();
    bytes[..length].to_vec()
}

fn drained(socket: &UdpSocket) {
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.recv(&mut [0; 2048]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

// §8 and §9. Derive the OFF records from the wire contract, independently
// of the sender, encoder and decoder.
fn off_pair(socket: &UdpSocket, tick: u64, session: Option<u64>) {
    for (part, count) in [(0, 180), (1, 108)] {
        let wire = receive(socket);
        let offset = if session.is_some() { 24 } else { 16 };
        assert_eq!(wire.len(), offset + 8 * count);
        assert_eq!(&wire[..4], b"PNTL");
        assert_eq!(wire[4], if session.is_some() { 2 } else { 1 });
        assert_eq!(wire[5], 0);
        assert_eq!(u16::from_le_bytes([wire[6], wire[7]]) as usize, count);
        assert_eq!(&wire[8..16], &tick.to_le_bytes());
        if let Some(id) = session {
            assert_eq!(&wire[16..24], &id.to_le_bytes());
        }
        for (i, entry) in wire[offset..].chunks_exact(8).enumerate() {
            let ordinal = 180 * part + i;
            let (kind, id) = if ordinal < 256 {
                (1, ordinal)
            } else {
                (4, ordinal - 256)
            };
            assert_eq!(entry, [kind, 0, id as u8, 0, 0, 0, 0, 0]);
        }
    }
}

#[test]
fn c_d_real_tapped_link_reports_typed_stream_hold_and_stop_but_observes_only_data() {
    for (session, device) in [
        (None, Device::Bank(4)),
        (Some(0x8877_6655_4433_2211), Device::Bank(4)),
        (Some(22), Device::Missing),
        (None, Device::OpenError),
    ] {
        let socket = loopback();
        let address = socket.local_addr().unwrap();
        let enabled = saved(&["S1=4"], true);
        let (mut owner, mut trace) = host(device);
        let mut tap = owner.tap().unwrap();
        let (send, observed) = mpsc::sync_channel(64);
        let (mut tx, link) = TelemetryLink::open_with_tap(&address.to_string(), move |d, loss| {
            if let Some(packet) = d {
                send.try_send((*packet, loss)).unwrap();
            }
            tap(d, loss);
        })
        .unwrap();
        assert_eq!(link.destination(), address);
        let status = match device {
            Device::Missing => Absent,
            Device::OpenError => Fault,
            _ => Armed,
        };
        assert_eq!(owner.attach(Some(map()), true, &enabled, false), status);
        trace.factory(&[(S, 1, 4)]);
        if status == Armed {
            trace.expect(report(4, false));
        }
        let mut stream = Stream::new(session);
        let first = stream.frame(23, true);
        stream.state.coils[255] = true;
        let next = stream.frame(24, false);
        assert!(tx.push_batch(&first));
        assert!(tx.push_batch(&next));
        for source in first.datagrams().iter().chain(next.datagrams()) {
            let (copy, loss) = observed.recv_timeout(HANG).unwrap();
            assert_eq!(loss, 0);
            assert_eq!(copy.as_bytes(), source.as_bytes());
            assert_eq!(receive(&socket), source.as_bytes());
        }
        if status == Armed {
            trace.expect(report(4, true));
        }
        assert_eq!(owner.service(&enabled, false), status);
        assert_eq!(owner.stop().is_err(), status == Fault);
        if status == Armed {
            trace.shutdown(&[4]);
        }
        let hold = tx.hold().clone();
        hold.set(true);
        off_pair(&socket, 24, session);
        let summary = link.stop();
        assert_eq!(summary.send_errors, 0);
        assert_eq!(summary.ring_dropped, 0);
        assert_eq!(tx.dropped(), 0);
        // Six data, one or more hold pairs and a separate final pair.
        // Check every repeat if descheduled across a repeat boundary.
        assert!(summary.sent >= 10);
        assert_eq!(summary.sent % 2, 0);
        for _ in 0..(summary.sent - 8) / 2 {
            off_pair(&socket, 24, session);
        }
        drained(&socket);
        assert!(matches!(
            observed.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        trace.exhausted();
    }
}

#[test]
fn c_d_before_first_tick_even_a_held_link_is_silent_then_final_flush_is_complete() {
    let (mut owner, trace) = host(Device::Bank(8));
    let disabled = saved(&["W1=1"], false);
    for populated in [false, true] {
        let socket = loopback();
        let address = socket.local_addr().unwrap();
        let (mut tx, link) =
            TelemetryLink::open_with_tap(&address.to_string(), owner.tap().unwrap()).unwrap();
        assert_eq!(owner.attach(Some(map()), true, &disabled, false), Off);
        owner.stop().unwrap();
        let mut stream = Stream::new(Some(91));
        stream.state.switches[0] = true;
        let data = stream.frame(51, true);
        if populated {
            assert!(tx.push_batch(&data));
        } else {
            tx.hold().set(true);
        }
        let result = link.stop();
        assert_eq!(result.sent, if populated { 7 } else { 0 });
        assert_eq!((result.send_errors, result.ring_dropped), (0, 0));
        if populated {
            for packet in data.datagrams() {
                assert_eq!(receive(&socket), packet.as_bytes());
            }
            off_pair(&socket, 51, Some(91));
        }
        drained(&socket);
        trace.exhausted();
    }
}
