//! The Tables panel: the filtered, virtualised table list with the details
//! of the focused table on the side.

use super::{Panel, PanelCtx, column};
use crate::ui::menu::{MenuInput, MenuState, Panel as MenuPanel, TableLoadState};
use crate::ui::scan::{TableEntry, TableFeature, TableStatus};
use crate::ui::view::{BADGE_FILL, ERROR_TEXT, FOCUS_FILL, MenuView, TITLE_TEXT};
use pin_render::ui::egui;

/// Vertical inner margin of a table row, points (each side).
const ROW_MARGIN_Y: f32 = 2.0;
/// Horizontal inner margin of a table row, points (each side).
const ROW_MARGIN_X: f32 = 4.0;

/// The same for the table browser (list + details need less width).
const TABLES_SIDE_BY_SIDE_MIN_WIDTH: f32 = 560.0;
/// Width (side by side) or height (stacked) share of the table list.
const TABLE_LIST_FRACTION: f32 = 0.5;

/// The table browser panel (menu tab "Tables"): rows `1..` are the filtered
/// tables ([`MenuState::visible_tables`]).
#[derive(Copy, Clone, Debug, Default)]
pub struct TablesPanel;

impl Panel for TablesPanel {
    fn title(&self) -> &'static str {
        MenuPanel::Tables.label()
    }

    fn row_count(&self, state: &MenuState) -> usize {
        state.visible_tables().len()
    }

    fn draw(&self, ui: &mut egui::Ui, ctx: &mut PanelCtx<'_>) {
        ctx.view.tables(ui, ctx.state, ctx.scroll, ctx.out);
    }
}

impl MenuView {
    pub(in crate::ui) fn tables(
        &mut self,
        ui: &mut egui::Ui,
        state: &MenuState,
        scroll: bool,
        out: &mut Vec<MenuInput>,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Filter:");
            let mut filter = state.filter().to_owned();
            if ui
                .add(egui::TextEdit::singleline(&mut filter).desired_width(160.0))
                .changed()
            {
                out.push(MenuInput::SetFilter(filter));
            }
            if ui.button("Rescan").clicked() {
                out.push(MenuInput::Rescan);
            }
            ui.label(format!(
                "{} of {} tables",
                state.visible_tables().len(),
                state.tables().len()
            ));
        });
        let focused = state.focused_table();
        let (w, h) = (ui.available_width(), ui.available_height());
        // List and details side by side; a narrow (portrait) panel stacks
        // them so badge rows keep a usable width.
        if w >= TABLES_SIDE_BY_SIDE_MIN_WIDTH {
            let left = (w * TABLE_LIST_FRACTION).floor();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(left, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(left);
                        ui.set_max_height(h);
                        table_list(ui, state, focused, scroll, out);
                    },
                );
                ui.separator();
                column(ui, h, |ui| self.details_or_hint(ui, state, focused, out));
            });
        } else {
            let top = (h * TABLE_LIST_FRACTION).floor();
            ui.allocate_ui(egui::vec2(w, top), |ui| {
                ui.set_max_height(top);
                table_list(ui, state, focused, scroll, out);
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("pin_menu_details")
                .auto_shrink([false, false])
                .show(ui, |ui| self.details_or_hint(ui, state, focused, out));
        }
    }

    fn details_or_hint(
        &mut self,
        ui: &mut egui::Ui,
        state: &MenuState,
        focused: Option<usize>,
        out: &mut Vec<MenuInput>,
    ) {
        if let Some(i) = focused {
            let t = &state.tables()[i];
            self.table_details(ui, t, state.load_state(), i, out);
        } else {
            ui.label("Select a table.");
        }
    }

    fn table_details(
        &mut self,
        ui: &mut egui::Ui,
        t: &TableEntry,
        load: &TableLoadState,
        index: usize,
        out: &mut Vec<MenuInput>,
    ) {
        ui.label(egui::RichText::new(t.title()).strong().color(TITLE_TEXT));
        match &t.status {
            TableStatus::Ready(info) => {
                if let Some(art) = &info.preview {
                    let tex = self.preview_texture(ui.ctx(), &t.path, art);
                    let max_w = ui.available_width().min(256.0);
                    let scale = (max_w / art.width as f32).min(160.0 / art.height as f32);
                    ui.image((
                        tex,
                        egui::vec2(art.width as f32 * scale, art.height as f32 * scale),
                    ));
                } else {
                    ui.label(egui::RichText::new("(no preview)").weak());
                }
                if let Some(e) = &info.preview_error {
                    ui.label(egui::RichText::new(format!("Preview: {e}")).color(ERROR_TEXT));
                }
                ui.label(format!("by {}", info.author));
                ui.label(format!(
                    "version {} · {} player{}",
                    info.version,
                    info.players_max,
                    if info.players_max == 1 { "" } else { "s" }
                ));
                if info.warning_count > 0 {
                    ui.label(format!("{} validation warning(s)", info.warning_count));
                }
                badges(ui, &info.features);
                let busy = load.is_busy();
                let label = if busy { "Loading…" } else { "Play" };
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(egui::RichText::new(label).strong()),
                    )
                    .clicked()
                {
                    out.push(MenuInput::LoadTable(index));
                }
            }
            TableStatus::Broken(e) => {
                ui.label(egui::RichText::new("Cannot be loaded:").color(ERROR_TEXT));
                egui::ScrollArea::vertical()
                    .id_salt("pin_menu_error")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(e).monospace().color(ERROR_TEXT));
                    });
            }
        }
        match load {
            TableLoadState::Failed { path, error } if *path == t.path => {
                ui.label(egui::RichText::new(format!("Load failed: {error}")).color(ERROR_TEXT));
            }
            TableLoadState::Loading(path) | TableLoadState::LoadRequested(path)
                if *path == t.path =>
            {
                ui.label("Loading…");
            }
            _ => {}
        }
    }
}

/// Height of one table row in `ui`'s style, points (without the spacing
/// between rows): the margins, the title line, the item spacing and the
/// author / badges line (at least an interactive row high). Every row has
/// this height whatever its content, so the list can be virtualised.
fn table_row_height(ui: &egui::Ui) -> f32 {
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let small = ui.text_style_height(&egui::TextStyle::Small);
    let second = small.max(ui.spacing().interact_size.y);
    (2.0 * ROW_MARGIN_Y + body + ui.spacing().item_spacing.y + second).ceil()
}

/// The scrolling table list, virtualised: only the rows in the viewport are
/// laid out ([`egui::ScrollArea::show_rows`]). The focused row is scrolled
/// into view only when `scroll` (the focus just changed), wherever it is in
/// the list.
fn table_list(
    ui: &mut egui::Ui,
    state: &MenuState,
    focused: Option<usize>,
    scroll: bool,
    out: &mut Vec<MenuInput>,
) {
    let visible = state.visible_tables();
    let area = egui::ScrollArea::vertical()
        .id_salt("pin_menu_tables")
        .auto_shrink([false, false]);
    if visible.is_empty() {
        area.show(ui, |ui| {
            ui.label("No tables found.");
        });
        return;
    }
    let row_h = table_row_height(ui);
    let pitch = row_h + ui.spacing().item_spacing.y;
    let focused_row = focused.and_then(|f| visible.iter().position(|&i| i == f));
    area.show_rows(ui, row_h, visible.len(), |ui, rows| {
        if scroll && let Some(r) = focused_row {
            // The row may be outside `rows` (not laid out): scroll to where
            // it sits in the full-height content.
            let top = ui.max_rect().top() + (r as f32 - rows.start as f32) * pitch;
            let rect = egui::Rect::from_min_size(
                egui::pos2(ui.max_rect().left(), top),
                egui::vec2(ui.max_rect().width(), row_h),
            );
            ui.scroll_to_rect(rect, None);
        }
        for &i in &visible[rows] {
            let t = &state.tables()[i];
            let resp = table_row(ui, t, focused == Some(i), row_h);
            if resp.double_clicked() {
                out.push(MenuInput::LoadTable(i));
            } else if resp.clicked() {
                out.push(MenuInput::FocusTable(i));
            }
        }
    });
}

fn badges(ui: &mut egui::Ui, features: &[TableFeature]) {
    ui.horizontal_wrapped(|ui| {
        for f in features {
            // A plain label (known size, so the row wraps between badges)
            // with a coloured background; it never wraps inside itself.
            ui.add(egui::Label::new(badge_text(f)).wrap_mode(egui::TextWrapMode::Extend));
        }
    });
}

/// One fixed-height (`row_h`) list row: the title (truncated), then the
/// author and as many badges as fit (or a broken table's first error line,
/// truncated), all clipped to the row.
fn table_row(ui: &mut egui::Ui, t: &TableEntry, focused: bool, row_h: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::hover(),
    );
    if ui.is_rect_visible(rect) {
        if focused {
            ui.painter().rect_filled(rect, 0.0, FOCUS_FILL);
        }
        let inner = rect.shrink2(egui::vec2(ROW_MARGIN_X, ROW_MARGIN_Y));
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        row.set_clip_rect(rect.intersect(ui.clip_rect()));
        row.add(egui::Label::new(egui::RichText::new(t.title()).strong()).truncate());
        row.horizontal(|ui| match &t.status {
            TableStatus::Ready(info) => {
                ui.add(egui::Label::new(egui::RichText::new(&info.author).small()).truncate());
                for f in &info.features {
                    let galley = badge_text(f).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Extend),
                        f32::INFINITY,
                        egui::TextStyle::Small,
                    );
                    // Only whole badges that fit; the rest are in the details.
                    if galley.size().x + ui.spacing().item_spacing.x > ui.available_width() {
                        break;
                    }
                    ui.add(egui::Label::new(galley));
                }
            }
            TableStatus::Broken(e) => {
                let first = e.lines().next().unwrap_or("");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Broken: {first}"))
                            .small()
                            .color(ERROR_TEXT),
                    )
                    .truncate(),
                );
            }
        });
    }
    ui.interact(
        rect,
        egui::Id::unique(("pin_menu_table_row", &t.path)),
        egui::Sense::click(),
    )
}

/// A badge label's text: the label padded, white on [`BADGE_FILL`].
fn badge_text(f: &TableFeature) -> egui::WidgetText {
    egui::RichText::new(format!(" {} ", f.label()))
        .small()
        .color(egui::Color32::WHITE)
        .background_color(BADGE_FILL)
        .into()
}
