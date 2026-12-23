//! KP-223 (#520) pause settings: `[game] pause_on_menu`,
//! `pause_on_focus_loss`, `resume_countdown_s` in `config.toml`, the Game
//! menu tab and the apply list (requirement 9), and the parser's bounded
//! random-bytes run (R11).
//!
//! GPU-free, no sleeping, no wall-clock assertions (R6).

use pin_app::orchestrator::pause::PauseState;
use pin_app::ui::panels::{GamePanel, Panel as PanelTrait, panel_for, visible_panels};
use pin_app::ui::{
    AppConfig, AppSetting, ApplyTiming, ConfigWarning, MenuController, MenuInput, MenuShare,
    MenuState, Panel, SettingChange, SettingRow, UiCommand, changed_settings,
};
use proptest::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("impl_pause_cfg_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Requirement 9: the defaults (menu and focus loss pause, no countdown).
#[test]
fn defaults() {
    let g = AppConfig::default().game;
    assert!(g.pause_on_menu && g.pause_on_focus_loss);
    assert_eq!(g.resume_countdown_s, 0);
    assert!(g.is_empty());
}

/// Requirement 9: the three keys round-trip through TOML in `[game]`, load
/// without warnings, and a non-default section is written.
#[test]
fn keys_round_trip() {
    let l = AppConfig::from_toml_str(
        "[game]\npause_on_menu = false\npause_on_focus_loss = false\nresume_countdown_s = 3\n",
    );
    assert_eq!(l.warnings, []);
    assert!(!l.config.game.pause_on_menu && !l.config.game.pause_on_focus_loss);
    assert_eq!(l.config.game.resume_countdown_s, 3);
    let text = l.config.to_toml_string().unwrap();
    assert!(text.contains("[game]"), "{text}");
    for k in [
        "pause_on_menu = false",
        "pause_on_focus_loss = false",
        "resume_countdown_s = 3",
    ] {
        assert!(text.contains(k), "{k} in {text}");
    }
    let back = AppConfig::from_toml_str(&text);
    assert_eq!(back.warnings, []);
    assert_eq!(back.config, l.config);
}

/// Requirement 9: an out-of-range countdown gives one `InvalidValue`
/// warning and the default; a wrong type the same, the rest of the file
/// kept.
#[test]
fn out_of_range_countdown_warns_and_resets() {
    for text in [
        "[game]\nresume_countdown_s = 4\n",
        "[game]\nresume_countdown_s = 255\n",
        "[game]\nresume_countdown_s = 300\n",
        "[game]\nresume_countdown_s = -1\n",
        "[game]\nresume_countdown_s = \"2\"\n",
    ] {
        let l = AppConfig::from_toml_str(&format!("wireframe = true\n{text}"));
        assert_eq!(l.config.game.resume_countdown_s, 0, "{text}");
        assert!(l.config.wireframe);
        let bad: Vec<_> = l
            .warnings
            .iter()
            .filter(|w| matches!(w, ConfigWarning::InvalidValue { key, .. } if key == "game.resume_countdown_s"))
            .collect();
        assert_eq!(bad.len(), 1, "{text}: {:?}", l.warnings);
        assert_eq!(l.warnings.len(), 1, "{text}: {:?}", l.warnings);
    }
    let l = AppConfig::from_toml_str("[game]\npause_on_menu = 1\n");
    assert!(l.config.game.pause_on_menu);
    assert_eq!(l.warnings.len(), 1);
}

/// Requirement 9 (and #508's acceptance): a default `[game]` is never
/// written, so the default save and the existing golden files stay
/// byte-identical.
#[test]
fn default_game_section_is_not_written_and_goldens_resave_identically() {
    let dir = scratch("golden");
    let path = dir.join("config.toml");
    AppConfig::default().save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[game]"), "{text}");
    assert_eq!(text, fixture("kp211_golden_default.toml"));
    for name in ["default", "populated", "messy", "dualstage"] {
        let golden = fixture(&format!("kp211_golden_{name}.toml"));
        let l = AppConfig::from_toml_str(&golden);
        assert_eq!(l.config.to_toml_string().unwrap(), golden, "{name}");
    }
    let l = AppConfig::from_toml_str("[game]\npause_on_menu = true\n");
    assert!(!l.config.to_toml_string().unwrap().contains("[game]"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A small seeded generator (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// R11: a `[game]` table followed by bounded random bytes (and the valid
/// table with random byte flips) never panics, and whatever loads keeps a
/// countdown in range.
#[test]
fn game_table_survives_random_bytes() {
    let valid =
        b"[game]\npause_on_menu = false\npause_on_focus_loss = true\nresume_countdown_s = 2\n";
    for seed in 0..64u64 {
        let mut rng = Rng(seed);
        let len = (rng.next() % 4_096) as usize;
        let mut bytes = b"[game]\n".to_vec();
        bytes.extend(
            (0..len).map(|_| b" =[]\".\nabcdefgimnoprstu_0123456789\n"[(rng.next() % 34) as usize]),
        );
        let l = AppConfig::from_toml_bytes(&bytes);
        assert!(l.config.game.resume_countdown_s <= 3);
        let mut b = valid.to_vec();
        for _ in 0..6 {
            let at = (rng.next() as usize) % b.len();
            b[at] = rng.next() as u8;
        }
        let l = AppConfig::from_toml_bytes(&b);
        assert!(l.config.game.resume_countdown_s <= 3);
    }
}

proptest! {
    /// R11 / requirement 9: any integer countdown loads in range, with a
    /// warning exactly when it was out of range.
    #[test]
    fn any_countdown_loads_in_range(v in -1_000i64..1_000) {
        let l = AppConfig::from_toml_str(&format!("[game]\nresume_countdown_s = {v}\n"));
        let ok = (0..=3).contains(&v);
        prop_assert_eq!(l.warnings.is_empty(), ok);
        prop_assert_eq!(i64::from(l.config.game.resume_countdown_s), if ok { v } else { 0 });
    }
}

/// Requirement 9: Game follows Input, ahead of Frame pacing, Graphics and
/// Cabinet. The gamepad reaches its three rows in order and each changes
/// the config.
#[test]
fn game_tab_rows_in_gamepad_order_and_each_changes_the_config() {
    assert_eq!(
        Panel::ALL,
        [
            Panel::Tables,
            Panel::Display,
            Panel::Input,
            Panel::Game,
            Panel::Pacing,
            Panel::Graphics,
            Panel::Cabinet
        ]
    );
    assert_eq!(Panel::Input.next(), Panel::Game);
    // KP-238: the Frame pacing tab follows Game, then Graphics (KP-237 #534).
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Graphics.prev(), Panel::Pacing);
    assert_eq!(Panel::Pacing.prev(), Panel::Game);
    let shown: Vec<_> = visible_panels().map(|p| p.title()).collect();
    assert_eq!(
        shown,
        [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet"
        ]
    );
    assert!(GamePanel.visible());
    assert_eq!(panel_for(Panel::Game).title(), "Game");
    let mut m = MenuState::new(AppConfig::default());
    assert_eq!(GamePanel.nav_rows(&m), SettingRow::GAME);
    assert_eq!(GamePanel.row_count(&m), 3);
    m.apply(MenuInput::Toggle);
    for _ in 0..3 {
        m.apply(MenuInput::Right);
    }
    assert_eq!(m.panel(), Panel::Game);
    assert_eq!(m.row_count(), 4);
    let mut rows = Vec::new();
    for _ in 0..5 {
        m.apply(MenuInput::Down);
        if let Some(r) = m.focused_setting()
            && rows.last() != Some(&r)
        {
            rows.push(r);
        }
    }
    assert_eq!(rows, SettingRow::GAME);
    // Row 3 (countdown): Right steps up to 3 and stops; Left steps down.
    assert_eq!(m.setting_text(SettingRow::ResumeCountdown), "Off");
    for want in [1u8, 2, 3, 3] {
        m.apply(MenuInput::Right);
        assert_eq!(m.config().game.resume_countdown_s, want);
    }
    assert_eq!(m.setting_text(SettingRow::ResumeCountdown), "3 s");
    m.apply(MenuInput::Left);
    assert_eq!(m.config().game.resume_countdown_s, 2);
    // Rows 1 and 2 toggle with Select.
    m.apply(MenuInput::Up);
    m.apply(MenuInput::Select);
    assert!(!m.config().game.pause_on_focus_loss);
    assert_eq!(m.setting_text(SettingRow::PauseOnFocusLoss), "Off");
    m.apply(MenuInput::Up);
    m.apply(MenuInput::Select);
    assert!(!m.config().game.pause_on_menu);
    assert_eq!(m.setting_text(SettingRow::PauseOnMenu), "Off");
    assert!(
        m.drain_commands()
            .iter()
            .any(|c| matches!(c, UiCommand::ConfigChanged(_)))
    );
    // Direct sets clamp the countdown.
    m.apply(MenuInput::Set(SettingChange::ResumeCountdown(9)));
    assert_eq!(m.config().game.resume_countdown_s, 3);
    assert_eq!(
        SettingChange::number(SettingRow::ResumeCountdown, 2.4),
        Some(SettingChange::ResumeCountdown(2))
    );
    assert_eq!(SettingRow::ResumeCountdown.range().unwrap().max, 3.0);
    for r in SettingRow::GAME {
        assert!(!r.label().is_empty());
    }
}

/// Requirement 9: the pause settings are one apply-list entry, applied
/// live, and listed when any of the three changes.
#[test]
fn pause_settings_apply_live() {
    assert!(AppSetting::ALL.contains(&AppSetting::Pause));
    assert_eq!(AppSetting::Pause.timing(), ApplyTiming::Live);
    assert_eq!(AppSetting::Pause.label(), "pause settings");
    let a = AppConfig::default();
    for change in 0..3 {
        let mut b = a.clone();
        match change {
            0 => b.game.pause_on_menu = false,
            1 => b.game.pause_on_focus_loss = false,
            _ => b.game.resume_countdown_s = 1,
        }
        assert_eq!(changed_settings(&a, &b), [AppSetting::Pause]);
    }
}

/// Requirement 4 (b) and 9: the menu controller sets the menu reason on
/// open (default) and clears it on close, hands the countdown setting to
/// the pause state and saves the change to `config.toml`; the menu share
/// carries the pause state to the render thread.
#[test]
fn menu_controller_drives_the_pause_state() {
    let dir = scratch("controller");
    let path = dir.join("config.toml");
    let (mut c, _) = MenuController::load(&path);
    let pause = Arc::new(PauseState::new());
    c.set_pause(Arc::clone(&pause));
    assert!(Arc::ptr_eq(c.pause().unwrap(), &pause));
    c.toggle(1, &mut |_| {});
    assert!(pause.is_paused());
    c.apply(
        MenuInput::Set(SettingChange::ResumeCountdown(2)),
        2,
        &mut |_| {},
    );
    assert_eq!(pause.resume_countdown_s(), 2);
    c.toggle(3, &mut |_| {});
    assert!(!pause.is_paused() && pause.in_countdown());
    let saved = AppConfig::load(&path).config;
    assert_eq!(saved.game.resume_countdown_s, 2);
    let share = MenuShare::new();
    assert!(share.pause().is_none());
    let share = share.with_pause(Arc::clone(&pause));
    assert!(Arc::ptr_eq(share.pause().unwrap(), &pause));
    let _ = std::fs::remove_dir_all(dir);
}
