//! KP-116 (#246), SPEC §4 Subphase 4.4 (input panel profile choice, table
//! browser rescan) and REQ-VIEW-006: deferred findings of CodeRabbit
//! gate-review round 14.
//!
//! (a) The input panel offers only profiles the keyboard can use: the auto
//!     profile and the built-ins `keyboard_router` accepts (gamepads are
//!     always auto-detected, so a gamepad-only profile is never offered).
//! (b) A `config.toml` naming an unsupported profile id still loads: the
//!     keyboard keeps the auto-detected fallback, nothing crashes and the
//!     stored id is not silently rewritten.
//! (c) The cabinet keyboard's rescan key and the controller's rescan button
//!     reach `MenuController` as `MenuInput::Rescan` while a table is running
//!     and the menu is open over it, and start one scan; repeated requests
//!     while a scan is queued coalesce into one.
//!
//! Black-box: public `pin_app::ui` / `pin_app::platform` API only. Headless,
//! no sleeps, no wall-clock assertion (R6).

#[path = "ui_fixtures.rs"]
mod fixtures;

use pin_app::platform::{EventForwarder, InputRouter, Translated, gamepad_button};
use pin_app::ui::{
    AUTO_PROFILE, AppConfig, MENU_RESCAN_BUTTON, MENU_RESCAN_SCANCODE, MenuController, MenuInput,
    MenuState, Panel, SettingChange, SettingRow, TABLES_DIR_NAME, TableLoadState,
    default_profile_choices, is_menu_rescan_button, is_menu_rescan_key, is_menu_toggle_button,
    is_menu_toggle_key, keyboard_router, scan_tables,
};
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetInput, InputEvent};
use pin_input::{DeviceProfile, GamepadButton, RawInput, builtin_profiles, detect};
use pin_render::topology::WindowEvent;
use proptest::prelude::*;
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};
use std::path::{Path, PathBuf};

// ------------------------------------------------------------ helpers

fn sink() -> impl FnMut(InputEvent) {
    |_| {}
}

/// Whether a built-in profile binds at least one keyboard key.
fn binds_keys(p: &DeviceProfile) -> bool {
    p.buttons.iter().any(|(r, _)| matches!(r, RawInput::Key(_)))
        || p.nudge_buttons
            .iter()
            .any(|(r, _)| matches!(r, RawInput::Key(_)))
}

/// Built-in profile ids that bind no keyboard key (gamepad-only).
fn gamepad_only_ids() -> Vec<String> {
    builtin_profiles()
        .iter()
        .filter(|p| !binds_keys(p))
        .map(|p| p.id.clone())
        .collect()
}

/// Built-in profile ids that bind keyboard keys.
fn keyboard_ids() -> Vec<String> {
    builtin_profiles()
        .iter()
        .filter(|p| binds_keys(p))
        .map(|p| p.id.clone())
        .collect()
}

/// Asserts the profile-choice invariant of (a) on `choices`.
fn assert_keyboard_choices(choices: &[String]) {
    assert_eq!(
        choices.first().map(String::as_str),
        Some(AUTO_PROFILE),
        "the auto profile is offered first: {choices:?}"
    );
    for id in choices {
        assert!(
            id == AUTO_PROFILE || keyboard_router(id).is_ok(),
            "offered profile {id:?} is rejected by the keyboard router: {choices:?}"
        );
    }
    for id in gamepad_only_ids() {
        assert!(
            !choices.contains(&id),
            "gamepad-only profile {id:?} is offered: {choices:?}"
        );
    }
    for id in keyboard_ids() {
        assert!(
            choices.contains(&id),
            "keyboard profile {id:?} is not offered: {choices:?}"
        );
    }
    let mut dedup = choices.to_vec();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), choices.len(), "duplicates: {choices:?}");
}

fn key(down: bool, sc: Scancode, ts: u64, repeat: bool) -> Event {
    let (timestamp, window_id, keycode, scancode, keymod, which, raw) =
        (ts, 1, None, Some(sc), Mod::NOMOD, 0, 0);
    if down {
        Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    } else {
        Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    }
}

const PAD: u32 = 7;

fn pad(down: bool, button: Button, ts: u64) -> Event {
    let which = JoystickId::new(PAD);
    if down {
        Event::GamepadButtonDown {
            timestamp: ts,
            which,
            button,
        }
    } else {
        Event::GamepadButtonUp {
            timestamp: ts,
            which,
            button,
        }
    }
}

/// A config file holding only `input_profile = "<id>"`.
fn config_with_profile(dir: &Path, id: &str) -> (PathBuf, Vec<u8>) {
    let path = dir.join("config.toml");
    let bytes = format!("input_profile = \"{id}\"\n").into_bytes();
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

/// Opens the menu's input panel with the focus on the input-profile row.
fn focus_profile_row(c: &mut MenuController) {
    if !c.is_open() {
        c.toggle(1, &mut sink());
    }
    c.apply(MenuInput::ShowPanel(Panel::Input), 2, &mut sink());
    let row = SettingRow::INPUT
        .iter()
        .position(|r| *r == SettingRow::InputProfile)
        .expect("input panel has a profile row");
    c.apply(MenuInput::FocusRow(row + 1), 3, &mut sink());
    assert_eq!(c.menu().focused_setting(), Some(SettingRow::InputProfile));
}

// ------------------------------------------------------------ (a)

/// REQ: SPEC §4 Subphase 4.4 deliverable 4 (input panel: profile); KP-116 (a).
/// A fresh `MenuState` offers the auto profile first, then only profiles the
/// keyboard router accepts; no gamepad-only built-in id appears (pre-fix the
/// gamepad built-ins were offered and the router rejected them).
#[test]
fn spec_4_4_fresh_menu_offers_only_keyboard_profiles() {
    assert!(
        !gamepad_only_ids().is_empty(),
        "the shipped profiles include a gamepad-only one (the case under test)"
    );
    assert!(!keyboard_ids().is_empty());
    let menu = MenuState::new(AppConfig::default());
    assert_keyboard_choices(menu.profile_choices());
    assert_eq!(menu.profile_choices(), default_profile_choices().as_slice());
    assert_keyboard_choices(&default_profile_choices());
    // The router side of the same contract.
    assert!(keyboard_router(AUTO_PROFILE).is_ok());
    for id in gamepad_only_ids() {
        assert!(keyboard_router(&id).is_err(), "{id}");
    }
    for id in keyboard_ids() {
        let r = keyboard_router(&id).expect("keyboard profile accepted");
        assert_eq!(r.keyboard_profile(), id);
    }
}

/// REQ: SPEC §4 Subphase 4.4 deliverable 4; KP-116 (a). Cycling the input
/// profile row in the running app's menu (`MenuController`, loaded from a
/// fresh config) visits every offered profile and never a gamepad-only one;
/// each value it settles on is accepted by the keyboard router.
#[test]
fn spec_4_4_cycling_the_profile_row_never_lands_on_a_gamepad_profile() {
    let dir = fixtures::temp_dir("kp116_cycle");
    let (mut c, warnings) = MenuController::load(dir.join("config.toml"));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_keyboard_choices(c.menu().profile_choices());
    let offered = c.menu().profile_choices().to_vec();
    focus_profile_row(&mut c);
    let mut seen = vec![c.config().input_profile.clone()];
    for step in 0..(offered.len() * 2 + 1) {
        c.apply(MenuInput::Right, 10 + step as u64, &mut sink());
        let id = c.config().input_profile.clone();
        assert!(
            id == AUTO_PROFILE || keyboard_router(&id).is_ok(),
            "cycled onto {id:?}"
        );
        assert!(offered.contains(&id), "{id:?} is not an offered choice");
        seen.push(id);
    }
    for id in &offered {
        assert!(seen.contains(id), "{id:?} never reached: {seen:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------ (b)

/// REQ: SPEC §4 Subphase 4.4 (config.toml, input profile); KP-116 (b).
/// A config naming a gamepad-only or unknown profile id still loads: no
/// panic, the stored id is kept (in memory and on disk, also across a save of
/// an unrelated change), no backup is made as if content were lost, and the
/// keyboard keeps the auto fallback (`keyboard_router` refuses the id, the
/// app keeps `InputRouter::new`, the auto-detected keyboard profile).
#[test]
fn spec_4_4_unsupported_stored_profile_loads_with_auto_fallback() {
    let mut ids = gamepad_only_ids();
    ids.push("no_such_profile".to_owned());
    let auto_keyboard = detect(None, true).id.clone();
    assert_eq!(InputRouter::new().keyboard_profile(), auto_keyboard);
    for id in ids {
        let dir = fixtures::temp_dir("kp116_unsupported");
        let (path, bytes) = config_with_profile(&dir, &id);

        let load = AppConfig::load(&path);
        assert_eq!(load.config.input_profile, id, "AppConfig::load kept the id");

        let (mut c, _warnings) = MenuController::load(&path);
        assert_eq!(c.config().input_profile, id, "not silently rewritten");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "load wrote nothing");
        assert!(
            !dir.join("config.toml.bak").exists(),
            "a profile id is not lost content"
        );
        // The menu still offers only keyboard profiles.
        assert_keyboard_choices(c.menu().profile_choices());

        // The fallback: the router refuses the id and says so; the app keeps
        // the auto-detected keyboard profile.
        match keyboard_router(&id) {
            Ok(r) => panic!("{id:?} accepted as {:?}", r.keyboard_profile()),
            Err(e) => assert!(!e.is_empty()),
        }

        // A save of an unrelated change keeps the stored id.
        c.toggle(5, &mut sink());
        c.apply(
            MenuInput::Set(SettingChange::Wireframe(true)),
            6,
            &mut sink(),
        );
        assert!(c.saves() >= 1, "the change was saved");
        let reread = AppConfig::load(&path).config;
        assert!(reread.wireframe);
        assert_eq!(reread.input_profile, id, "the save rewrote the stored id");

        // Cycling from the unsupported value lands on an offered choice.
        focus_profile_row(&mut c);
        c.apply(MenuInput::Right, 7, &mut sink());
        let now = c.config().input_profile.clone();
        assert!(
            c.menu().profile_choices().contains(&now),
            "cycled from {id:?} onto {now:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// REQ: SPEC §4 Subphase 4.4, R11; KP-116 (b). Any stored profile id
    /// (arbitrary text, TOML-escaped) loads without panicking; an id that is
    /// neither the auto profile nor a keyboard built-in is refused by the
    /// keyboard router (the caller keeps the auto profile).
    #[test]
    fn spec_4_4_any_stored_profile_id_loads(id in ".{0,40}") {
        let text = format!(
            "input_profile = {}\n",
            toml_basic_string(&id)
        );
        let load = AppConfig::from_toml_str(&text);
        let stored = load.config.input_profile.clone();
        let accepted = keyboard_router(&stored).is_ok();
        let known = stored == AUTO_PROFILE || keyboard_ids().contains(&stored);
        prop_assert_eq!(accepted, known, "id {:?}", stored);
        let menu = MenuState::new(load.config);
        assert_keyboard_choices(menu.profile_choices());
    }
}

/// A TOML basic string literal for `s`.
fn toml_basic_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ------------------------------------------------------------ (c)

/// The app's main-thread path with the table browser on and a table running.
struct App {
    fwd: EventForwarder,
    ring: SpscConsumer<InputEvent>,
    _windows: SpscConsumer<WindowEvent>,
    tmp: PathBuf,
}

impl App {
    /// A run without `--table`: the browser lists one bundle, the player
    /// loads it from the menu (the app's load succeeds) and the menu closes
    /// over the running table.
    fn running_table(tag: &str) -> App {
        let tmp = fixtures::temp_dir(tag);
        let tables = tmp.join(TABLES_DIR_NAME);
        fixtures::write_dir(&tables.join("a_table"), &fixtures::bundle_files());
        let (mut c, _w) = MenuController::load(tmp.join("config.toml"));
        let scanned = scan_tables(&tables);
        assert_eq!(scanned.len(), 1);
        assert!(scanned[0].is_ready(), "{:?}", scanned[0]);
        c.set_tables(scanned);
        c.set_browser_enabled(true);

        let (itx, irx) = channel::<InputEvent>(1024);
        let (wtx, wrx) = channel::<WindowEvent>(64);
        let mut fwd = EventForwarder::new(itx, wtx);
        fwd.set_router(InputRouter::new());
        fwd.gamepad_added(PAD, None);
        fwd.set_menu(c);
        let mut app = App {
            fwd,
            ring: irx,
            _windows: wrx,
            tmp,
        };
        // The browser opens the menu; the player loads table 0.
        app.esc(10);
        assert!(app.menu().is_open());
        app.fwd
            .menu_mut()
            .unwrap()
            .apply(MenuInput::LoadTable(0), 20, &mut sink());
        let (id, _path) = app
            .fwd
            .menu_mut()
            .unwrap()
            .take_load_request()
            .expect("a load request");
        app.fwd.menu_mut().unwrap().finish_load(id, Ok(()));
        assert!(matches!(
            app.menu().menu().load_state(),
            TableLoadState::Loaded(_)
        ));
        assert!(!app.menu().is_open(), "a successful load closes the menu");
        // No scan was asked for by any of that.
        assert!(!app.take_rescan());
        let _ = app.drain();
        app
    }

    fn menu(&self) -> &MenuController {
        self.fwd.menu().expect("menu set")
    }

    fn take_rescan(&mut self) -> bool {
        self.fwd.menu_mut().unwrap().take_rescan_request()
    }

    fn send(&mut self, ev: &Event) -> Translated {
        self.fwd.forward(ev)
    }

    fn esc(&mut self, ts: u64) {
        let _ = self.send(&key(true, Scancode::Escape, ts, false));
        let _ = self.send(&key(false, Scancode::Escape, ts + 1, false));
    }

    fn drain(&mut self) -> Vec<InputEvent> {
        let mut v = Vec::new();
        while let Some(e) = self.ring.pop() {
            v.push(e);
        }
        v
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

/// REQ: SPEC §4 Subphase 4.4 (table browser rescan), REQ-VIEW-006; KP-116 (c).
/// The rescan key is the R key and the rescan button is D-pad down; neither
/// is the menu toggle.
#[test]
fn spec_4_4_rescan_key_and_button_constants() {
    assert_eq!(MENU_RESCAN_SCANCODE, 21);
    assert_eq!(MENU_RESCAN_SCANCODE, Scancode::R as i32 as u32);
    assert!(is_menu_rescan_key(MENU_RESCAN_SCANCODE));
    assert!(!is_menu_toggle_key(MENU_RESCAN_SCANCODE));
    assert!(!is_menu_rescan_key(Scancode::Escape as i32 as u32));
    assert_eq!(MENU_RESCAN_BUTTON, GamepadButton::DpadDown);
    assert_eq!(gamepad_button(Button::DPadDown), Some(MENU_RESCAN_BUTTON));
    assert!(is_menu_rescan_button(MENU_RESCAN_BUTTON));
    assert!(!is_menu_toggle_button(MENU_RESCAN_BUTTON));
    assert!(!is_menu_rescan_button(GamepadButton::DpadUp));
}

/// REQ: SPEC §4 Subphase 4.4 (table browser rescan), REQ-VIEW-006; KP-116 (c).
/// With a table running and the menu open over it, the cabinet keyboard's R
/// key reaches `MenuController` as `MenuInput::Rescan`: the forwarder returns
/// `Translated::Ignored`, nothing reaches the simulation, and the app takes
/// exactly one scan request; repeated presses (and key repeats) while that
/// scan is queued coalesce into it. After the app took it, a new press asks
/// for a new scan. Pre-fix the key never reached the menu (no scan).
#[test]
fn spec_4_4_rescan_key_starts_one_scan_while_a_table_runs() {
    let mut app = App::running_table("kp116_rescan_key");
    // The table is running: a flipper press reaches the simulation.
    let _ = app.send(&key(true, Scancode::LShift, 100, false));
    assert_eq!(
        app.drain(),
        vec![InputEvent::button(100, CabinetInput::LeftFlipper, true)]
    );
    app.esc(200);
    assert!(app.menu().is_open());
    let _ = app.drain(); // the opening's release of the held flipper
    let r = app.send(&key(true, Scancode::R, 300, false));
    assert_eq!(r, Translated::Ignored);
    let _ = app.send(&key(true, Scancode::R, 310, true)); // key repeat
    let _ = app.send(&key(false, Scancode::R, 320, false));
    let r = app.send(&key(true, Scancode::R, 330, false));
    assert_eq!(r, Translated::Ignored);
    let _ = app.send(&key(false, Scancode::R, 340, false));
    assert!(
        app.drain().is_empty(),
        "the rescan key reached the simulation"
    );
    assert!(app.menu().is_open(), "rescan keeps the menu open");
    assert!(app.take_rescan(), "the rescan key started a scan");
    assert!(
        !app.take_rescan(),
        "repeated rescans coalesce into one scan"
    );
    // Once the app has taken (started) the scan, a new press asks again.
    let _ = app.send(&key(true, Scancode::R, 400, false));
    assert!(app.take_rescan());
    assert!(!app.take_rescan());
}

/// REQ: SPEC §4 Subphase 4.4 (table browser rescan), REQ-VIEW-006; KP-116 (c).
/// The controller's rescan button (D-pad down) does the same with the menu
/// open; mixed with the R key while a scan is queued, still one scan.
#[test]
fn spec_4_4_rescan_button_starts_one_scan_while_a_table_runs() {
    let mut app = App::running_table("kp116_rescan_button");
    app.esc(200);
    assert!(app.menu().is_open());
    let _ = app.drain();
    let r = app.send(&pad(true, Button::DPadDown, 300));
    assert_eq!(r, Translated::Ignored);
    let _ = app.send(&pad(false, Button::DPadDown, 310));
    let _ = app.send(&pad(true, Button::DPadDown, 320));
    let _ = app.send(&pad(false, Button::DPadDown, 330));
    let _ = app.send(&key(true, Scancode::R, 340, false));
    assert!(app.drain().is_empty());
    assert!(app.menu().is_open());
    assert!(app.take_rescan(), "the rescan button started a scan");
    assert!(!app.take_rescan(), "one scan for the queued requests");
}

/// REQ: SPEC §4 Subphase 4.4, REQ-VIEW-006; KP-116 (c). With the menu
/// closed (the game has the controls) the rescan key and button go to the
/// input router unchanged: no scan is asked for and the menu stays closed.
#[test]
fn spec_4_4_rescan_inputs_are_game_inputs_while_the_menu_is_closed() {
    let mut app = App::running_table("kp116_rescan_closed");
    assert!(!app.menu().is_open());
    let _ = app.send(&key(true, Scancode::R, 300, false));
    let _ = app.send(&key(false, Scancode::R, 310, false));
    let _ = app.send(&pad(true, Button::DPadDown, 320));
    let _ = app.send(&pad(false, Button::DPadDown, 330));
    assert!(!app.menu().is_open());
    assert!(!app.take_rescan(), "a closed menu asked for a scan");
    // The router still drives the game.
    let _ = app.send(&key(true, Scancode::RShift, 400, false));
    assert_eq!(
        app.drain(),
        vec![InputEvent::button(400, CabinetInput::RightFlipper, true)]
    );
}
