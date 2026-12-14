//! REQ-VIEW-002. Click the checkbox's text, where a stepper would be inert.
use pin_app::ui::{MenuInput, MenuState, MenuView, Panel, SettingChange, SettingRow};
use pin_render::ui::{egui, overlay_style, raw_input};

fn label(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
    match shape {
        egui::Shape::Text(t) if t.galley.text() == text => {
            Some(t.pos + t.galley.rect.center().to_vec2())
        }
        egui::Shape::Vec(children) => children.iter().find_map(|c| label(c, text)),
        _ => None,
    }
}

#[test]
fn show_pip_click_toggles_and_focuses_checkbox() {
    let ctx = egui::Context::default();
    overlay_style(&ctx);
    let mut view = MenuView::new();
    let mut menu = MenuState::default();
    menu.apply(MenuInput::Toggle);
    menu.apply(MenuInput::ShowPanel(Panel::Display));
    let mut frame =
        |events| view.run_frame(&ctx, raw_input([1280, 960], 1.0, events, None), &mut menu);
    frame(vec![]).0.drop_without_applying_deltas();
    let (out, _) = frame(vec![]);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| label(&s.shape, "Off"))
        .expect("unchecked PiP");
    out.drop_without_applying_deltas();
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(pos), click(true)])
        .0
        .drop_without_applying_deltas();
    let (out, inputs) = frame(vec![click(false)]);
    out.drop_without_applying_deltas();
    assert!(
        inputs.contains(&MenuInput::Set(SettingChange::ShowPip(true))),
        "{inputs:?}"
    );
    assert_eq!(menu.focused_setting(), Some(SettingRow::ShowPip));
    assert!(menu.config().show_pip);
}
