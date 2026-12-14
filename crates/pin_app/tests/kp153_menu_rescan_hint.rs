//! KP-153 (#350), SPEC §4 Subphase 4.4 (menu UI: every menu action is
//! reachable from cabinet input): the open menu's bottom hint names the
//! rescan input and agrees with the real bindings (`MENU_RESCAN_SCANCODE`,
//! `MENU_RESCAN_BUTTON`). Black-box, headless and GPU-free (R5); no sleeps
//! and no wall-clock assertions (R6). Rendered evidence is R12 order (a):
//! analytic assertions on the text the frame draws.

#[path = "ui_fixtures.rs"]
mod fixtures;

use pin_app::platform::{EventForwarder, InputRouter, Translated};
use pin_app::ui::view::menu_hint_text;
use pin_app::ui::{
    MENU_RESCAN_BUTTON, MENU_RESCAN_SCANCODE, MenuController, MenuInput, MenuState, MenuView,
    TABLES_DIR_NAME, scan_tables,
};
use pin_core::InputEvent;
use pin_core::spsc::{SpscConsumer, channel};
use pin_input::GamepadButton;
use pin_render::topology::WindowEvent;
use pin_render::ui::{overlay_style, raw_input};
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};

const SEP: &str = " · ";
const ORIGINAL: [&str; 5] = [
    "Esc / Guide: close",
    "Flippers: up/down",
    "Upper flippers: left/right",
    "Start: select",
    "Action: back",
];

/// The clause of the hint that mentions "rescan".
fn rescan_clause(hint: &str) -> String {
    hint.split(SEP)
        .find(|c| c.to_lowercase().contains("rescan"))
        .unwrap_or_else(|| panic!("no rescan clause in {hint:?}"))
        .to_owned()
}

/// SPEC §4 4.4: the hint contains "rescan" (case-insensitive).
#[test]
fn kp153_hint_mentions_rescan() {
    assert!(menu_hint_text().to_lowercase().contains("rescan"));
}

/// SPEC §4 4.4: the hint names both bound inputs; the bindings are pinned
/// through the constants so a rebinding that forgets the hint fails.
#[test]
fn kp153_hint_names_key_and_button_of_the_bindings() {
    assert_eq!(MENU_RESCAN_SCANCODE, 21);
    assert_eq!(MENU_RESCAN_SCANCODE, Scancode::R as i32 as u32);
    assert_eq!(MENU_RESCAN_BUTTON, GamepadButton::DpadDown);
    let clause = rescan_clause(&menu_hint_text());
    assert!(
        clause
            .split(|c: char| !c.is_alphanumeric())
            .any(|t| t == "R"),
        "key R missing: {clause:?}"
    );
    let l = clause.to_lowercase();
    assert!(
        l.contains("d-pad down") || l.contains("dpad down"),
        "button missing: {clause:?}"
    );
}

/// SPEC §4 4.4 (regression): the five original clauses survive in order and
/// the rescan clause is joined to them with the same " · " separator.
#[test]
fn kp153_original_clauses_kept_in_order_with_same_separator() {
    let hint = menu_hint_text();
    let mut at = 0;
    for c in ORIGINAL {
        let i = hint[at..]
            .find(c)
            .unwrap_or_else(|| panic!("{c:?} missing or out of order in {hint:?}"));
        at += i + c.len();
    }
    let clauses: Vec<&str> = hint.split(SEP).collect();
    assert!(clauses.len() >= 6, "{hint:?}");
    for c in ORIGINAL {
        assert!(
            clauses.contains(&c),
            "{c:?} is not a separated clause: {hint:?}"
        );
    }
    let rescan = rescan_clause(&hint);
    assert!(!ORIGINAL.contains(&rescan.as_str()));
}

/// SPEC §4 4.4 (determinism): identical on repeated calls, one line, short.
#[test]
fn kp153_hint_is_deterministic_single_line_and_short() {
    let a = menu_hint_text();
    for _ in 0..10 {
        assert_eq!(a, menu_hint_text());
    }
    assert!(!a.contains('\n') && !a.contains('\r'));
    assert!(a.chars().count() < 200, "{} chars", a.chars().count());
}

fn frame_text(state: &mut MenuState, size: [u32; 2]) -> String {
    let ctx = egui::Context::default();
    overlay_style(&ctx);
    let mut view = MenuView::new();
    let mut text = String::new();
    // A few frames so layout settles; the last frame's text is kept.
    for i in 0..3 {
        let raw = raw_input(size, 1.0, Vec::new(), Some(f64::from(i) / 60.0));
        let (out, _inputs) = view.run_frame(&ctx, raw, state);
        text.clear();
        for clipped in &out.shapes {
            collect(&clipped.shape, &mut text);
        }
        out.drop_without_applying_deltas();
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect(shape: &egui::Shape, out: &mut String) {
    match shape {
        egui::Shape::Text(t) => {
            out.push_str(t.galley.text());
            out.push(' ');
        }
        egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
        _ => {}
    }
}

fn open_state() -> MenuState {
    let mut m = MenuState::default();
    m.apply(MenuInput::Toggle);
    assert!(m.is_open());
    m
}

/// SPEC §4 4.4, R12 (a): the open menu draws the hint (rescan, D-pad down and
/// the first clause) at a normal and a narrow overlay size; closed draws none.
#[test]
fn kp153_rendered_frame_contains_hint_open_and_not_closed() {
    for size in [[1280, 720], [480, 800]] {
        let text = frame_text(&mut open_state(), size);
        let lower = text.to_lowercase();
        assert!(lower.contains("rescan"), "{size:?}: {text:?}");
        assert!(lower.contains("d-pad down"), "{size:?}: {text:?}");
        assert!(text.contains("Esc / Guide: close"), "{size:?}: {text:?}");
        let mut closed = MenuState::default();
        assert!(!closed.is_open());
        let t = frame_text(&mut closed, size);
        assert!(!t.to_lowercase().contains("rescan"), "{size:?}: {t:?}");
        assert!(!t.contains("Esc / Guide"), "{size:?}: {t:?}");
    }
}

fn key(down: bool, sc: Scancode, ts: u64) -> Event {
    let (timestamp, window_id, keycode, scancode, keymod, repeat, which, raw) =
        (ts, 1, None, Some(sc), Mod::NOMOD, false, 0, 0);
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

struct Rig {
    fwd: EventForwarder,
    _ring: SpscConsumer<InputEvent>,
    _windows: SpscConsumer<WindowEvent>,
    tmp: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

/// An app main-thread path with the browser on and the menu open.
fn open_rig(tag: &str) -> Rig {
    let tmp = fixtures::temp_dir(tag);
    let tables = tmp.join(TABLES_DIR_NAME);
    fixtures::write_dir(&tables.join("a_table"), &fixtures::bundle_files());
    let (mut c, _w) = MenuController::load(tmp.join("config.toml"));
    c.set_tables(scan_tables(&tables));
    c.set_browser_enabled(true);
    let (itx, irx) = channel::<InputEvent>(1024);
    let (wtx, wrx) = channel::<WindowEvent>(64);
    let mut fwd = EventForwarder::new(itx, wtx);
    fwd.set_router(InputRouter::new());
    fwd.gamepad_added(PAD, None);
    fwd.set_menu(c);
    let _ = fwd.forward(&key(true, Scancode::Escape, 10));
    let _ = fwd.forward(&key(false, Scancode::Escape, 11));
    assert!(fwd.menu().unwrap().is_open());
    Rig {
        fwd,
        _ring: irx,
        _windows: wrx,
        tmp,
    }
}

/// SPEC §4 4.4 (binding agreement): with the menu open, both inputs the hint
/// names produce a rescan request (`MenuInput::Rescan`), so the hint cannot
/// name an input that does nothing.
#[test]
fn kp153_named_inputs_really_rescan_while_open() {
    let mut r = open_rig("kp153_key");
    assert!(!r.fwd.menu_mut().unwrap().take_rescan_request());
    let t = r.fwd.forward(&key(true, Scancode::R, 100));
    assert_eq!(t, Translated::Ignored);
    let _ = r.fwd.forward(&key(false, Scancode::R, 110));
    assert!(
        r.fwd.menu_mut().unwrap().take_rescan_request(),
        "R did not rescan"
    );

    let mut r = open_rig("kp153_pad");
    let t = r.fwd.forward(&pad(true, Button::DPadDown, 100));
    assert_eq!(t, Translated::Ignored);
    let _ = r.fwd.forward(&pad(false, Button::DPadDown, 110));
    assert!(
        r.fwd.menu_mut().unwrap().take_rescan_request(),
        "D-pad down did not rescan"
    );
}
