//! #534 KP-237: the Graphics tab and its five trail rows (GPU-free; menu
//! state machine and the egui frame only).

use pin_app::ui::panels::{ALL_PANELS, visible_panels};
use pin_app::ui::{
    AppConfig, MenuInput, MenuState, MenuView, Panel, SettingChange, SettingRow, TRAIL_PALETTE,
    TrailsColor, UiCommand, trail_color_choices, trail_color_label,
};
use pin_render::ui::{egui, overlay_style, raw_input};

const ROWS: [SettingRow; 5] = [
    SettingRow::TrailsEnabled,
    SettingRow::TrailsLength,
    SettingRow::TrailsOpacity,
    SettingRow::TrailsColor,
    SettingRow::TrailsFade,
];

fn on_graphics() -> MenuState {
    let mut m = MenuState::new(AppConfig::default());
    m.apply(MenuInput::Toggle);
    while m.panel() != Panel::Graphics {
        m.apply(MenuInput::Right);
    }
    m
}

fn last_config(m: &mut MenuState) -> Option<AppConfig> {
    m.drain_commands().into_iter().rev().find_map(|c| match c {
        UiCommand::ConfigChanged(c) => Some(*c),
        _ => None,
    })
}

/// Settings rule "every option is in the in-game menu": the Graphics tab is
/// sixth after Frame pacing, followed by Cabinet (#539 KP-242). Three
/// registered panels remain hidden.
#[test]
fn kp237_graphics_tab_is_the_only_new_visible_panel() {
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
    assert_eq!(Panel::Graphics.label(), "Graphics");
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
    let hidden: Vec<_> = ALL_PANELS
        .iter()
        .filter(|p| !p.visible())
        .map(|p| p.title())
        .collect();
    assert_eq!(hidden, ["Physics", "Audio", "Controls"]);
    assert_eq!(Panel::Input.next(), Panel::Game);
    assert_eq!(Panel::Game.next(), Panel::Pacing);
    assert_eq!(Panel::Pacing.next(), Panel::Graphics);
    assert_eq!(Panel::Graphics.next(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.next(), Panel::Tables);
    assert_eq!(Panel::Tables.prev(), Panel::Cabinet);
    assert_eq!(Panel::Cabinet.prev(), Panel::Graphics);
    assert_eq!(Panel::Graphics.prev(), Panel::Pacing);
    assert_eq!(Panel::COUNT, 7);
}

/// Gamepad: Down walks the five trail rows before the quality controls.
/// Back returns to the tab bar.
#[test]
fn kp237_rows_reachable_by_gamepad_in_order() {
    let mut m = on_graphics();
    assert_eq!(m.focus(), 0);
    assert!(m.row_count() > 6);
    let mut seen = Vec::new();
    for _ in 0..6 {
        m.apply(MenuInput::Down);
        seen.push(m.focused_setting().unwrap());
    }
    assert_eq!(&seen[..5], &ROWS);
    assert_eq!(seen[5], SettingRow::RenderQuality);
    m.apply(MenuInput::Back);
    assert_eq!((m.panel(), m.focus()), (Panel::Graphics, 0));
}

/// The rows change `AppConfig.graphics.trails` live (a `ConfigChanged`
/// per edit), step within their ranges, and the colour row cycles the
/// ball's tint and the palette.
#[test]
fn kp237_rows_edit_the_config_live() {
    let mut m = on_graphics();
    m.drain_commands();
    m.apply(MenuInput::Down);
    m.apply(MenuInput::Select);
    let c = last_config(&mut m).expect("toggle saved");
    assert!(c.graphics.trails.enabled);
    assert_eq!(m.setting_text(SettingRow::TrailsEnabled), "On");
    m.apply(MenuInput::Left);
    assert!(!m.config().graphics.trails.enabled);
    m.apply(MenuInput::Right);
    // Length: 50 ms steps, clamped to 50..=1000.
    m.apply(MenuInput::Down);
    m.apply(MenuInput::Right);
    assert_eq!(m.config().graphics.trails.length_ms, 300);
    assert_eq!(m.setting_text(SettingRow::TrailsLength), "300 ms");
    for _ in 0..40 {
        m.apply(MenuInput::Right);
    }
    assert_eq!(m.config().graphics.trails.length_ms, 1000);
    for _ in 0..40 {
        m.apply(MenuInput::Left);
    }
    assert_eq!(m.config().graphics.trails.length_ms, 50);
    // Opacity: 0.05 steps in 0..=1.
    m.apply(MenuInput::Down);
    m.apply(MenuInput::Right);
    assert!((m.config().graphics.trails.opacity - 0.65).abs() < 1e-6);
    for _ in 0..30 {
        m.apply(MenuInput::Right);
    }
    assert_eq!(m.config().graphics.trails.opacity, 1.0);
    // Colour: Ball, then the palette, wrapping.
    m.apply(MenuInput::Down);
    let choices = trail_color_choices();
    assert_eq!(choices.len(), 1 + TRAIL_PALETTE.len());
    assert_eq!(choices[0], TrailsColor::Ball);
    for want in choices.iter().cycle().skip(1).take(choices.len() + 1) {
        m.apply(MenuInput::Select);
        assert_eq!(m.config().graphics.trails.color, *want);
    }
    m.apply(MenuInput::Left);
    assert_eq!(m.config().graphics.trails.color, TrailsColor::Ball);
    assert_eq!(m.setting_text(SettingRow::TrailsColor), "Ball");
    m.apply(MenuInput::Left);
    assert_eq!(
        m.setting_text(SettingRow::TrailsColor),
        TRAIL_PALETTE[TRAIL_PALETTE.len() - 1].0
    );
    assert_eq!(trail_color_label(TrailsColor::Custom([1, 2, 3])), "#010203");
    // Fade: down to 0 and no further.
    m.apply(MenuInput::Down);
    for _ in 0..30 {
        m.apply(MenuInput::Left);
    }
    assert_eq!(m.config().graphics.trails.fade, 0.0);
    let c = last_config(&mut m).expect("edits saved");
    assert_eq!(c.graphics.trails, m.config().graphics.trails);
}

/// Direct edits (slider drags) are clamped; non-finite values give the
/// default; a no-op edit emits nothing.
#[test]
fn kp237_direct_edits_are_clamped() {
    let mut m = on_graphics();
    m.drain_commands();
    for (change, check) in [
        (
            SettingChange::TrailsLength(5),
            &(|c: &AppConfig| c.graphics.trails.length_ms == 50) as &dyn Fn(&AppConfig) -> bool,
        ),
        (SettingChange::TrailsLength(u32::MAX), &|c| {
            c.graphics.trails.length_ms == 1000
        }),
        (SettingChange::TrailsOpacity(7.0), &|c| {
            c.graphics.trails.opacity == 1.0
        }),
        (SettingChange::TrailsOpacity(f32::NAN), &|c| {
            c.graphics.trails.opacity == 0.6
        }),
        (SettingChange::TrailsFade(-1.0), &|c| {
            c.graphics.trails.fade == 0.0
        }),
        (SettingChange::TrailsFade(f32::INFINITY), &|c| {
            c.graphics.trails.fade == 1.0
        }),
        (
            SettingChange::TrailsColor(TrailsColor::Custom([9, 9, 9])),
            &|c| c.graphics.trails.color == TrailsColor::Custom([9, 9, 9]),
        ),
        (SettingChange::TrailsEnabled(true), &|c| {
            c.graphics.trails.enabled
        }),
    ] {
        m.apply(MenuInput::Set(change.clone()));
        assert!(check(m.config()), "{change:?}");
    }
    m.drain_commands();
    m.apply(MenuInput::Set(SettingChange::TrailsEnabled(true)));
    assert!(m.pending_commands().is_empty(), "no change, no command");
    // The slider mapping of the numeric rows.
    assert_eq!(
        SettingChange::number(SettingRow::TrailsLength, 449.6),
        Some(SettingChange::TrailsLength(450))
    );
    assert_eq!(
        SettingChange::number(SettingRow::TrailsFade, 0.5),
        Some(SettingChange::TrailsFade(0.5))
    );
    assert_eq!(
        SettingChange::number(SettingRow::TrailsOpacity, 0.25),
        Some(SettingChange::TrailsOpacity(0.25))
    );
    assert_eq!(SettingChange::number(SettingRow::TrailsColor, 1.0), None);
    let r = SettingRow::TrailsLength.range().unwrap();
    assert_eq!((r.min, r.max, r.step), (50.0, 1000.0, 50.0));
    assert!(SettingRow::TrailsEnabled.range().is_none());
    for row in ROWS {
        assert!(!row.label().is_empty());
    }
}

/// The drawn Graphics panel shows the seven tabs, its "Ball trails" heading
/// and the five row labels.
#[test]
fn kp237_graphics_panel_draws_its_rows() {
    let mut m = on_graphics();
    let ctx = egui::Context::default();
    overlay_style(&ctx);
    let mut view = MenuView::new();
    let mut last = None;
    for f in 0..3 {
        let raw = raw_input([1024, 768], 1.0, Vec::new(), Some(f as f64 / 60.0));
        let out = view.run_frame(&ctx, raw, &mut m).0;
        if let Some(prev) = last.replace(out) {
            let prev: egui::FullOutput = prev;
            prev.drop_without_applying_deltas();
        }
    }
    let out = last.unwrap();
    let mut texts = Vec::new();
    fn walk(s: &egui::Shape, v: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => v.push(t.galley.text().to_owned()),
            egui::Shape::Vec(xs) => xs.iter().for_each(|x| walk(x, v)),
            _ => {}
        }
    }
    for c in &out.shapes {
        walk(&c.shape, &mut texts);
    }
    out.drop_without_applying_deltas();
    for want in [
        "Tables",
        "Display",
        "Input",
        "Game",
        "Frame pacing",
        "Graphics",
        "Cabinet",
        "Ball trails",
        "Trail length (ms)",
        "Trail opacity",
        "Trail colour",
        "Trail fade",
    ] {
        assert!(texts.iter().any(|t| t == want), "{want} in {texts:?}");
    }
}
