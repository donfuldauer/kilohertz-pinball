//! The egui widgets of one menu frame, built from a [`MenuState`].
//!
//! CPU only: the result is an `egui::FullOutput` that the render thread
//! tessellates and paints with `pin_render::ui::OverlayPainter`. Clicks,
//! slider drags and text edits become [`MenuInput`]s, which are applied to the
//! state (so the state machine stays the single source of truth) and also
//! returned. The focused row is highlighted, so cabinet navigation is visible.
//!
//! Large lists stay cheap:
//! * the table list is virtualised: rows have a fixed height (`table_row_height`:
//!   a title line plus an author / badges line, clipped to the row) and only
//!   the rows inside the scroll viewport are laid out, so 4,096 tables cost
//!   the same per frame as a screenful;
//! * uploaded preview textures are a least-recently-used cache under
//!   [`PREVIEW_TEXTURE_BUDGET_BYTES`] (the table focused this frame is always
//!   kept), and textures of tables no longer listed, or whose preview a rescan
//!   changed, are dropped each frame in
//!   time linear in the cache and the table count.

use super::menu::{MENU_RESCAN_BUTTON, MENU_RESCAN_SCANCODE, MenuInput, MenuState, Panel};
use super::panels::{self, PanelCtx};
use super::scan::{PreviewArt, TableStatus};
use pin_render::ui::{egui, show_overlay};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Most bytes (`width × height × 4`, summed) of preview textures the menu
/// keeps uploaded: 64 MiB = 256 thumbnails of 256². Older textures are
/// evicted least recently used first.
pub const PREVIEW_TEXTURE_BUDGET_BYTES: u64 = 64 << 20;

/// Highlight of the focused row.
pub(in crate::ui) const FOCUS_FILL: egui::Color32 = egui::Color32::from_rgb(40, 70, 120);
/// Badge fill.
pub(in crate::ui) const BADGE_FILL: egui::Color32 = egui::Color32::from_rgb(60, 90, 60);
/// Error text.
pub(in crate::ui) const ERROR_TEXT: egui::Color32 = egui::Color32::from_rgb(255, 120, 110);
/// Footer key hints: light grey, ≈ 10:1 contrast on the near-black backdrop
/// (4.4 review N15 asks for ≥ 4.5:1).
pub const HINT_TEXT: egui::Color32 = egui::Color32::from_rgb(200, 200, 205);
/// Footer hint size relative to the body text height.
const HINT_SIZE_FRACTION: f32 = 0.8;
/// Accent for titles.
pub(in crate::ui) const TITLE_TEXT: egui::Color32 = egui::Color32::from_rgb(250, 230, 160);

/// Bound each additional upload to 16 MiB, even for a poster-sized custom print.
fn card_texture(ctx: &egui::Context, image: &pin_assets::ImageData) -> Option<egui::TextureHandle> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || w.checked_mul(h)?.checked_mul(4)? != image.rgba8.len() {
        return None;
    }
    let step = w.max(h).div_ceil(2048);
    let size = [w.div_ceil(step), h.div_ceil(step)];
    let pixels = image
        .rgba8
        .chunks_exact(w * 4)
        .step_by(step)
        .flat_map(|row| row.chunks_exact(4).step_by(step))
        .map(|p| egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]))
        .collect();
    Some(ctx.load_texture(
        "apron",
        egui::ColorImage::new(size, pixels),
        egui::TextureOptions::LINEAR,
    ))
}

/// One uploaded preview texture.
struct CachedPreview {
    tex: egui::TextureHandle,
    /// The pixels it was uploaded from (shared with the table list).
    rgba: Arc<[u8]>,
    /// `width × height × 4`.
    bytes: u64,
    /// [`MenuView::frame`] of the last frame that showed it.
    last_used: u64,
}

/// Per-session view data: preview textures uploaded to egui (an LRU cache
/// keyed by bundle path, see the module docs) and the scroll-into-view state.
#[derive(Default)]
pub struct MenuView {
    pub(in crate::ui) table: Option<std::sync::Arc<crate::orchestrator::TableVisuals>>,
    cards: Option<Vec<egui::TextureHandle>>,
    previews: BTreeMap<PathBuf, CachedPreview>,
    /// Sum of `bytes` over `previews`.
    preview_bytes: u64,
    /// Frames shown so far (the LRU clock).
    frame: u64,
    /// `(panel, focused row)` of the previous frame: the focused row is
    /// scrolled into view only on the frame the focus changed, so mouse-wheel
    /// scrolling is not undone every frame.
    last_focus: Option<(Panel, usize)>,
}

impl std::fmt::Debug for MenuView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuView")
            .field("previews", &self.previews.len())
            .finish()
    }
}

impl MenuView {
    /// An empty view.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes (`width × height × 4`, summed) of the preview textures currently
    /// uploaded; at most [`PREVIEW_TEXTURE_BUDGET_BYTES`] after every
    /// [`run_frame`](Self::run_frame).
    pub fn preview_texture_bytes(&self) -> u64 {
        self.preview_bytes
    }

    /// Number of preview textures currently uploaded.
    pub fn preview_texture_count(&self) -> usize {
        self.previews.len()
    }

    /// Runs one egui pass of the menu: lays out the widgets from `state`,
    /// applies the inputs they produced to `state`, and returns egui's output
    /// plus those inputs. A closed menu produces an empty frame.
    pub fn run_frame(
        &mut self,
        ctx: &egui::Context,
        raw: egui::RawInput,
        state: &mut MenuState,
    ) -> (egui::FullOutput, Vec<MenuInput>) {
        let mut inputs = Vec::new();
        let out = ctx.run_ui(raw, |ui| {
            inputs = self.show(ui, state);
        });
        (out, inputs)
    }

    /// Builds the menu into the root `ui` of a pass and applies the produced
    /// inputs to `state`. Returns the inputs.
    pub fn show(&mut self, ui: &mut egui::Ui, state: &mut MenuState) -> Vec<MenuInput> {
        if !state.is_open() {
            self.last_focus = None;
            return Vec::new();
        }
        if state.reading_apron {
            show_overlay(ui, |ui| self.apron_reader(ui));
            return Vec::new();
        }
        self.frame += 1;
        self.prune_previews(state);
        let focus_now = Some((state.panel(), state.focus()));
        let scroll = focus_now != self.last_focus;
        self.last_focus = focus_now;
        let mut out = Vec::new();
        show_overlay(ui, |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            self.header(ui, state, &mut out);
            // Notice line + key hints at their wrapped height for this width.
            let footer_h = footer_height(ui);
            let body_h = (ui.available_height() - footer_h).max(0.0);
            ui.allocate_ui(egui::vec2(ui.available_width(), body_h), |ui| {
                let mut ctx = PanelCtx {
                    view: self,
                    state,
                    scroll,
                    out: &mut out,
                };
                panels::panel_for(state.panel()).draw(ui, &mut ctx);
            });
            ui.separator();
            footer(ui, state);
        });
        // The table whose details were shown this frame (before the inputs
        // move the focus) keeps its texture.
        let keep = state
            .focused_table()
            .map(|i| state.tables()[i].path.clone());
        self.evict_previews(PREVIEW_TEXTURE_BUDGET_BYTES, keep.as_deref());
        state.apply_all(out.iter().cloned());
        out
    }

    /// Drops the textures of tables that are no longer listed or whose
    /// preview changed (a rescan): one pass over the tables (a map from
    /// their paths) and one over the cache. Pixels are compared only when
    /// the shared buffer is another one, i.e. once per rescan.
    fn prune_previews(&mut self, state: &MenuState) {
        if self.previews.is_empty() {
            return;
        }
        let listed: HashMap<&Path, &PreviewArt> = state
            .tables()
            .iter()
            .filter_map(|t| match &t.status {
                TableStatus::Ready(info) => Some((t.path.as_path(), info.preview.as_ref()?)),
                _ => None,
            })
            .collect();
        let mut freed = 0;
        self.previews.retain(|p, c| {
            let keep = listed.get(p.as_path()).is_some_and(|art| {
                c.tex.size() == [art.width as usize, art.height as usize]
                    && (Arc::ptr_eq(&c.rgba, &art.rgba) || c.rgba == art.rgba)
            });
            if keep && let Some(art) = listed.get(p.as_path()) {
                // Equal pixels in a new buffer: share it from now on.
                c.rgba = Arc::clone(&art.rgba);
            }
            if !keep {
                freed += c.bytes;
            }
            keep
        });
        self.preview_bytes -= freed;
    }

    /// Evicts least recently used textures (ties: path order) until the
    /// cache holds at most `budget` bytes, never the one of `keep`.
    fn evict_previews(&mut self, budget: u64, keep: Option<&Path>) {
        while self.preview_bytes > budget {
            let oldest = self
                .previews
                .iter()
                .filter(|(p, _)| Some(p.as_path()) != keep)
                .min_by_key(|(_, c)| c.last_used)
                .map(|(p, _)| p.clone());
            let Some(path) = oldest else { break };
            if let Some(c) = self.previews.remove(&path) {
                self.preview_bytes -= c.bytes;
            }
        }
    }

    /// The texture of `art` (the preview of the table at `path`), uploaded
    /// on first use and marked as used this frame.
    pub(in crate::ui) fn preview_texture(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        art: &PreviewArt,
    ) -> egui::TextureId {
        let frame = self.frame;
        if let Some(c) = self.previews.get_mut(path) {
            c.last_used = frame;
            return c.tex.id();
        }
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [art.width as usize, art.height as usize],
            &art.rgba,
        );
        let tex = ctx.load_texture(
            format!("preview:{}", path.display()),
            img,
            egui::TextureOptions::LINEAR,
        );
        let id = tex.id();
        let bytes = u64::from(art.width) * u64::from(art.height) * 4;
        self.preview_bytes += bytes;
        self.previews.insert(
            path.to_path_buf(),
            CachedPreview {
                tex,
                rgba: Arc::clone(&art.rgba),
                bytes,
                last_used: frame,
            },
        );
        id
    }

    fn apron_reader(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Rules & pricing");
            ui.label("I   Menu     Esc   Return to game");
        });
        ui.separator();
        let cards = self.cards.get_or_insert_with(|| {
            let Some(table) = &self.table else {
                return Vec::new();
            };
            table
                .apron_cards()
                .into_iter()
                .flatten()
                .filter_map(|img| card_texture(ui.ctx(), img))
                .collect()
        });
        if cards.is_empty() {
            ui.label("This table has no printed apron cards.");
            return;
        }
        let rect = ui.available_rect_before_wrap();
        let gap = 8.;
        let height = (rect.height() + gap) / cards.len() as f32 - gap;
        if height <= 0. || rect.width() <= 0. {
            return;
        }
        for (i, card) in cards.iter().enumerate() {
            let size = card.size_vec2();
            let scale = (rect.width() / size.x).min(height / size.y);
            let center = egui::pos2(
                rect.center().x,
                rect.top() + height * 0.5 + i as f32 * (height + gap),
            );
            ui.painter().image(
                card.id(),
                egui::Rect::from_center_size(center, size * scale),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::WHITE,
            );
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, state: &MenuState, out: &mut Vec<MenuInput>) {
        // A second row of tabs costs scarce body height on small landscape screens.
        // Tighten only the gaps so narrower layouts and apron buttons can still wrap.
        let size = ui.available_size();
        let compact = size.x < 700.0 && size.x > size.y;
        ui.horizontal_wrapped(|ui| {
            if compact {
                ui.spacing_mut().item_spacing.x = 3.0;
            }
            ui.label(
                egui::RichText::new("Kilohertz Pinball")
                    .strong()
                    .color(TITLE_TEXT),
            );
            if !compact {
                ui.add_space(16.0);
            }
            let tab_focus = state.focus() == 0;
            for p in Panel::ALL {
                let selected = state.panel() == p;
                let mut text = egui::RichText::new(p.label());
                if selected && tab_focus {
                    text = text.background_color(FOCUS_FILL).strong();
                }
                if ui.selectable_label(selected, text).clicked() && !selected {
                    out.push(MenuInput::ShowPanel(p));
                }
            }
            if self
                .table
                .as_ref()
                .is_some_and(|table| table.apron_cards().iter().any(Option::is_some))
                && ui.button("I  Rules & pricing").clicked()
            {
                out.push(MenuInput::Apron);
            }
        });
        if compact {
            ui.add(egui::Separator::default().spacing(2.0));
        } else {
            ui.separator();
        }
    }
}

/// Font of the footer hint (a fraction of the body text size).
fn hint_font(ui: &egui::Ui) -> egui::FontId {
    let body = egui::TextStyle::Body.resolve(ui.style());
    egui::FontId::new(
        ui.text_style_height(&egui::TextStyle::Body) * HINT_SIZE_FRACTION,
        body.family,
    )
}

/// Height to reserve for the footer (#350): the notice
/// line plus the hint laid out at the available width (it wraps to several
/// rows in a narrow window), never less than the old three-line budget.
fn footer_height(ui: &egui::Ui) -> f32 {
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let hint = ui
        .painter()
        .layout(
            menu_hint_text(),
            hint_font(ui),
            HINT_TEXT,
            ui.available_width(),
        )
        .size()
        .y;
    let spacing = ui.spacing().item_spacing.y;
    (body * 3.0 + 8.0).max(body + hint + spacing * 3.0 + 8.0)
}

fn footer(ui: &mut egui::Ui, state: &MenuState) {
    match state.notice() {
        Some(n) => ui.label(egui::RichText::new(n).color(ERROR_TEXT)),
        None => ui.label(egui::RichText::new(" ").small()),
    };
    ui.label(
        egui::RichText::new(menu_hint_text())
            .font(hint_font(ui))
            .color(HINT_TEXT),
    );
}

/// Display name of an SDL keyboard scancode: the letter for `A`..`Z`
/// (SDL scancodes 4..=29), otherwise a generic `key N`.
fn scancode_name(scancode: u32) -> String {
    match scancode {
        4..=29 => char::from(b'A' + (scancode - 4) as u8).to_string(),
        n => format!("key {n}"),
    }
}

/// Display name of a controller button: the D-pad directions are named,
/// anything else is the generic `button`.
fn button_name(button: pin_input::GamepadButton) -> &'static str {
    use pin_input::GamepadButton as B;
    match button {
        B::DpadUp => "D-pad up",
        B::DpadDown => "D-pad down",
        B::DpadLeft => "D-pad left",
        B::DpadRight => "D-pad right",
        _ => "button",
    }
}

/// The whole menu footer hint line: the navigation
/// clauses followed by the rescan clause, separated by ` · `. The rescan key
/// and button names are derived from [`MENU_RESCAN_SCANCODE`] and
/// [`MENU_RESCAN_BUTTON`], so the hint follows the bindings.
pub fn menu_hint_text() -> String {
    format!(
        "Esc / Guide: close · Flippers: up/down · Upper flippers: left/right · Start: select · Action: back · {} / {}: rescan",
        scancode_name(MENU_RESCAN_SCANCODE),
        button_name(MENU_RESCAN_BUTTON)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::scan::{PreviewArt, TableEntry, TableFeature, TableInfo, TableStatus};
    use pin_render::ui::{overlay_style, raw_input};

    /// `n` ready tables; each has a `side`² preview when `side > 0`.
    fn tables(n: usize, side: u32) -> Vec<TableEntry> {
        (0..n)
            .map(|k| TableEntry {
                path: PathBuf::from(format!("/t/t{k:04}")),
                file_name: format!("t{k:04}"),
                status: TableStatus::Ready(TableInfo {
                    id: format!("t{k}"),
                    name: format!("Table {k:04}"),
                    author: "Author".into(),
                    version: "1".into(),
                    players_max: 1,
                    features: vec![TableFeature::LuaRules, TableFeature::Multiball],
                    preview: (side > 0).then(|| PreviewArt {
                        file: "preview.png".into(),
                        width: side,
                        height: side,
                        rgba: vec![0; (side * side * 4) as usize].into(),
                    }),
                    preview_error: None,
                    warning_count: 0,
                }),
            })
            .collect()
    }

    struct Frames {
        ctx: egui::Context,
        view: MenuView,
        time: f64,
    }

    impl Frames {
        fn new() -> Frames {
            let ctx = egui::Context::default();
            overlay_style(&ctx);
            Frames {
                ctx,
                view: MenuView::new(),
                time: 0.0,
            }
        }

        fn run(&mut self, m: &mut MenuState) -> egui::FullOutput {
            self.time += 1.0 / 60.0;
            let raw = raw_input([1280, 800], 1.0, Vec::new(), Some(self.time));
            let (out, _) = self.view.run_frame(&self.ctx, raw, m);
            out
        }
    }

    fn count_shapes(out: &egui::FullOutput) -> usize {
        fn n(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(n).sum(),
                _ => 1,
            }
        }
        out.shapes.iter().map(|c| n(&c.shape)).sum()
    }

    fn texts(out: &egui::FullOutput) -> Vec<String> {
        fn walk(s: &egui::Shape, v: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => v.push(t.galley.text().to_owned()),
                egui::Shape::Vec(xs) => xs.iter().for_each(|x| walk(x, v)),
                _ => {}
            }
        }
        let mut v = Vec::new();
        for c in &out.shapes {
            walk(&c.shape, &mut v);
        }
        v
    }

    fn open(tables: Vec<TableEntry>) -> MenuState {
        let mut m = MenuState::default();
        m.set_tables(tables);
        m.apply(MenuInput::Toggle);
        m.drain_commands();
        m
    }

    #[test]
    fn apron_reader_missing_cards_and_return_to_menu() {
        let mut f = Frames::new();
        let mut m = open(Vec::new());
        m.apply(MenuInput::Apron);
        let mut frame = f.run(&mut m);
        let labels = texts(&frame);
        frame.textures_delta.clear();
        assert!(labels.iter().any(|t| t.contains("no printed apron cards")));
        m.apply(MenuInput::Right);
        assert_eq!(m.panel(), Panel::Tables);
        m.apply(MenuInput::Apron);
        let mut frame = f.run(&mut m);
        frame.textures_delta.clear();
        assert!(texts(&frame).iter().any(|t| t == "Tables"));
    }

    #[test]
    fn apron_reader_preserves_aspect_and_reuses_both_textures() {
        let mut f = Frames::new();
        let mut m = open(Vec::new());
        m.apply(MenuInput::Apron);
        let mut image = pin_assets::ImageData {
            width: 4096,
            height: 8,
            rgba8: vec![255; 4096 * 8 * 4],
        };
        assert_eq!(card_texture(&f.ctx, &image).unwrap().size(), [2048, 4]);
        image.width = 240;
        image.height = 80;
        image.rgba8.truncate(240 * 80 * 4);
        let first = card_texture(&f.ctx, &image).unwrap();
        image.rgba8[0] = 0;
        let second = card_texture(&f.ctx, &image).unwrap();
        let ids = [first.id(), second.id()];
        f.view.cards = Some(vec![first, second]);
        let mut out = f.run(&mut m);
        out.textures_delta.clear();
        let mut rects = Vec::new();
        for shape in out.shapes {
            if let egui::Shape::Mesh(mesh) = shape.shape
                && ids.contains(&mesh.texture_id)
            {
                let rect = mesh.calc_bounds();
                assert!(rect.width() > 400. && (rect.aspect_ratio() - 3.).abs() < 0.001);
                assert!(shape.clip_rect.contains_rect(rect));
                rects.push(rect);
            }
        }
        assert_eq!(rects.len(), 2);
        assert!(rects[0].bottom() < rects[1].top());
        let mut next = f.run(&mut m);
        assert!(
            next.textures_delta
                .set
                .iter()
                .all(|(id, _)| !ids.contains(id))
        );
        next.textures_delta.clear();
        image.rgba8.pop();
        assert!(card_texture(&f.ctx, &image).is_none());
    }

    /// #350: the hint names the rescan inputs derived
    /// from the bindings.
    #[test]
    fn spec_4_4_hint_names_rescan_inputs() {
        let h = menu_hint_text();
        assert!(h.to_lowercase().contains("rescan"), "{h}");
        assert!(h.contains(&scancode_name(MENU_RESCAN_SCANCODE)), "{h}");
        assert!(h.contains(button_name(MENU_RESCAN_BUTTON)), "{h}");
        assert!(h.contains("R / D-pad down: rescan"), "{h}");
        assert_eq!(scancode_name(999), "key 999");
        assert_eq!(button_name(pin_input::GamepadButton::South), "button");
    }

    /// #350: every pre-existing clause survives, in
    /// order, before the rescan clause.
    #[test]
    fn spec_4_4_hint_keeps_existing_clauses_in_order() {
        let h = menu_hint_text();
        let mut at = 0;
        for c in [
            "Esc / Guide: close",
            "Flippers: up/down",
            "Upper flippers: left/right",
            "Start: select",
            "Action: back",
            "rescan",
        ] {
            let i = h[at..]
                .find(c)
                .unwrap_or_else(|| panic!("{c} missing/out of order: {h}"));
            at += i + c.len();
        }
    }

    /// #350: an open-menu frame renders the rescan
    /// words in the footer text shapes and the footer stays within its area.
    #[test]
    fn spec_4_4_frame_shows_rescan_hint() {
        let mut m = open(tables(3, 0));
        let mut f = Frames::new();
        let mut all = String::new();
        for _ in 0..3 {
            let o = f.run(&mut m);
            all = texts(&o).join("");
            o.drop_without_applying_deltas();
        }
        assert!(all.contains(&menu_hint_text()), "{all}");
        assert!(all.contains("rescan"));
    }

    #[test]
    fn compact_menu_keeps_seven_tabs_and_display_audio_heading_visible() {
        use crate::ui::SettingRow;

        struct Label {
            text: String,
            rect: egui::Rect,
            clip: egui::Rect,
            rows: usize,
        }

        fn collect(shape: &egui::Shape, clip: egui::Rect, labels: &mut Vec<Label>) {
            match shape {
                egui::Shape::Text(t) => labels.push(Label {
                    text: t.galley.text().to_owned(),
                    rect: t.galley.rect.translate(t.pos.to_vec2()),
                    clip,
                    rows: t.galley.rows.len(),
                }),
                egui::Shape::Vec(shapes) => {
                    for child in shapes {
                        collect(child, clip, labels);
                    }
                }
                _ => {}
            }
        }

        let mut frames = Frames::new();
        let mut measure = |m: &mut MenuState, settle: usize| {
            let focus = (m.panel(), m.focus(), m.focused_setting());
            let mut labels = Vec::new();
            for step in 0..=settle {
                frames.time += 1.0 / 60.0;
                let raw = raw_input([800, 600], 1.0, Vec::new(), Some(frames.time));
                let (out, inputs) = frames.view.run_frame(&frames.ctx, raw, m);
                assert!(inputs.is_empty(), "drawing emitted {inputs:?}");
                assert_eq!((m.panel(), m.focus(), m.focused_setting()), focus);
                if step == settle {
                    for c in &out.shapes {
                        collect(&c.shape, c.clip_rect, &mut labels);
                    }
                }
                out.drop_without_applying_deltas();
            }
            labels
        };

        // The centered 80% overlay has a 12 pt margin on each side.
        let inner = egui::Rect::from_min_max(egui::pos2(92.0, 72.0), egui::pos2(708.0, 528.0));
        let tabs = [
            "Tables",
            "Display",
            "Input",
            "Game",
            "Frame pacing",
            "Graphics",
            "Cabinet",
        ];
        let visible = |labels: &[Label], name: &str| {
            let mut matches = labels.iter().filter(|label| label.text == name);
            let label = matches.next().unwrap_or_else(|| panic!("{name} missing"));
            assert!(matches.next().is_none(), "duplicate {name}");
            let rect = label.rect;
            let clip = label.clip;
            println!("{name} {rect:?} clip {clip:?} inner {inner:?}");
            assert!(
                rect.is_positive() && clip.contains_rect(rect) && inner.contains_rect(rect),
                "{name} {rect:?} outside clip {clip:?} or overlay {inner:?}"
            );
            if tabs.contains(&name) {
                assert_eq!(label.rows, 1, "{name} wrapped");
            }
            rect
        };

        let mut m = open(tables(1, 0));
        m.apply(MenuInput::Right);
        m.apply(MenuInput::Down);
        assert_eq!((m.panel(), m.focus()), (Panel::Display, 1));
        assert_eq!(m.focused_setting(), Some(SettingRow::DisplayMode));
        let first = measure(&mut m, 3);
        for hidden in ["Physics", "Audio", "Controls"] {
            assert!(
                !first.iter().any(|label| label.text == hidden),
                "{hidden} shown"
            );
        }
        let mut header = visible(&first, "Kilohertz Pinball");
        let y = header.center().y;
        for tab in tabs {
            let rect = visible(&first, tab);
            assert!(
                header.right() <= rect.left() && rect.top() <= y && y <= rect.bottom(),
                "{tab} {rect:?} overlaps or wraps after {header:?}"
            );
            header = header.union(rect);
        }
        let monitors = visible(&first, "Monitors");
        let audio = visible(&first, "Advanced · audio");
        let footer = visible(&first, &menu_hint_text());
        assert!(header.bottom() <= monitors.top());
        assert!(monitors.bottom() <= audio.top() && audio.bottom() <= footer.top());

        // Thirteen more Down presses reach the control below the heading.
        for _ in 0..13 {
            m.apply(MenuInput::Down);
        }
        assert_eq!(m.focused_setting(), Some(SettingRow::DecodedAudioBudget));
        let scrolled = measure(&mut m, 60);
        let budget = visible(&scrolled, "Audio decode budget");
        assert!(header.bottom() <= budget.top() && budget.bottom() <= footer.top());

        m.apply(MenuInput::Back);
        for panel in [
            Panel::Input,
            Panel::Game,
            Panel::Pacing,
            Panel::Graphics,
            Panel::Cabinet,
            Panel::Tables,
        ] {
            m.apply(MenuInput::Right);
            assert_eq!((m.panel(), m.focus()), (panel, 0));
        }
        m.apply(MenuInput::Left);
        assert_eq!((m.panel(), m.focus()), (Panel::Cabinet, 0));
        m.apply(MenuInput::Down);
        assert_eq!(m.focused_setting(), Some(SettingRow::CabinetSuggest));
        m.apply(MenuInput::Down);
        assert_eq!(m.focused_setting(), Some(SettingRow::CabinetLayout));
        let cabinet = measure(&mut m, 3);
        let preset = visible(&cabinet, "Layout preset");
        assert!(header.bottom() <= preset.top() && preset.bottom() <= footer.top());
    }

    /// #350: at 480 px wide the hint wraps to several
    /// rows and its whole galley (so "rescan") lies inside the clip rect of
    /// the footer and the screen; at 1280x720 it stays one row.
    #[test]
    fn spec_4_4_footer_hint_not_clipped_at_480_wide() {
        for (size, single_row) in [([480u32, 800u32], false), ([1280, 720], true)] {
            let mut m = open(tables(3, 0));
            let ctx = egui::Context::default();
            overlay_style(&ctx);
            let mut view = MenuView::new();
            let hint = menu_hint_text();
            let screen = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] as f32, size[1] as f32),
            );
            let mut found = false;
            for k in 0..3 {
                let raw = raw_input(size, 1.0, Vec::new(), Some(k as f64 / 60.0));
                let (out, _) = view.run_frame(&ctx, raw, &mut m);
                if k == 2 {
                    for c in &out.shapes {
                        let egui::Shape::Text(t) = &c.shape else {
                            continue;
                        };
                        if t.galley.text() != hint {
                            continue;
                        }
                        found = true;
                        let r = t.galley.rect.translate(t.pos.to_vec2());
                        let rows = t.galley.rows.len();
                        assert_eq!(rows == 1, single_row, "{size:?}: {rows} rows");
                        assert!(
                            c.clip_rect.contains_rect(r),
                            "{size:?}: hint {r:?} clipped by {:?}",
                            c.clip_rect
                        );
                        assert!(screen.contains_rect(r), "{size:?}: {r:?} off screen");
                    }
                }
                out.drop_without_applying_deltas();
            }
            assert!(found, "{size:?}: hint galley not drawn");
        }
    }

    /// #131: with 4,096 tables one frame lays out
    /// only the rows in view: a bounded number of shapes, about what a
    /// screenful of 40 tables costs.
    #[test]
    fn spec_4_4_table_list_is_virtualised() {
        let mut few = open(tables(40, 0));
        let mut many = open(tables(4096, 0));
        let mut f = Frames::new();
        let mut g = Frames::new();
        let (mut a, mut b) = (0, 0);
        for _ in 0..3 {
            let o = f.run(&mut few);
            a = count_shapes(&o);
            o.drop_without_applying_deltas();
            let o = g.run(&mut many);
            b = count_shapes(&o);
            let t = texts(&o);
            assert!(t.iter().any(|s| s == "Table 0000"));
            assert!(!t.iter().any(|s| s == "Table 4095"));
            o.drop_without_applying_deltas();
        }
        assert!(b < 400, "{b} shapes for 4,096 tables");
        assert!(b <= a + 10, "4,096 tables: {b} shapes, 40 tables: {a}");
    }

    /// #131: a focus change scrolls the focused row
    /// into view even when it was never laid out (far down a long list).
    #[test]
    fn spec_4_4_focus_scrolls_into_view() {
        let mut m = open(tables(4096, 0));
        let mut f = Frames::new();
        for target in [4000usize, 17, 4095, 0] {
            m.apply(MenuInput::FocusTable(target));
            let name = format!("Table {target:04}");
            let mut rows_with_name = 0;
            for _ in 0..40 {
                let o = f.run(&mut m);
                // The details column repeats the title; the list row is the
                // second occurrence.
                rows_with_name = texts(&o).iter().filter(|s| **s == name).count();
                o.drop_without_applying_deltas();
            }
            assert_eq!(rows_with_name, 2, "{name} not scrolled into view");
            assert_eq!(m.focused_table(), Some(target));
        }
    }

    /// #131: focusing more tables than the
    /// texture budget holds keeps the uploaded bytes within
    /// `PREVIEW_TEXTURE_BUDGET_BYTES` after every frame, always keeps the
    /// focused one, and evicts least recently used first.
    #[test]
    fn spec_4_4_preview_textures_stay_within_budget() {
        let per = 256u64 * 256 * 4;
        let n = (PREVIEW_TEXTURE_BUDGET_BYTES / per) as usize + 20;
        let mut m = open(tables(n, 256));
        let mut f = Frames::new();
        for i in 0..n {
            m.apply(MenuInput::FocusTable(i));
            let o = f.run(&mut m);
            o.drop_without_applying_deltas();
            let v = &f.view;
            assert!(v.preview_texture_bytes() <= PREVIEW_TEXTURE_BUDGET_BYTES);
            assert_eq!(
                v.preview_texture_bytes(),
                v.preview_texture_count() as u64 * per
            );
            assert!(
                v.previews.contains_key(&m.tables()[i].path),
                "focused {i} evicted"
            );
        }
        assert_eq!(f.view.preview_texture_count(), 256);
        // The oldest were evicted: the first 20 are gone, the last 256 stay.
        assert!(!f.view.previews.contains_key(&m.tables()[0].path));
        assert!(f.view.previews.contains_key(&m.tables()[n - 256].path));
        // Re-focusing an old one keeps it as the newest; the least recently
        // used (n - 256) goes.
        m.apply(MenuInput::FocusTable(3));
        let o = f.run(&mut m);
        o.drop_without_applying_deltas();
        assert!(f.view.previews.contains_key(&m.tables()[3].path));
        assert!(!f.view.previews.contains_key(&m.tables()[n - 256].path));
        assert!(f.view.preview_texture_bytes() <= PREVIEW_TEXTURE_BUDGET_BYTES);
    }

    /// #131: textures of tables that are no longer
    /// listed are dropped on the next frame, and the byte count follows.
    #[test]
    fn spec_4_4_removed_tables_drop_their_textures() {
        let all = tables(10, 8);
        let mut m = open(all.clone());
        let mut f = Frames::new();
        for i in 0..10 {
            m.apply(MenuInput::FocusTable(i));
            f.run(&mut m).drop_without_applying_deltas();
        }
        assert_eq!(f.view.preview_texture_count(), 10);
        assert_eq!(f.view.preview_texture_bytes(), 10 * 8 * 8 * 4);
        m.set_tables(all[..4].to_vec());
        f.run(&mut m).drop_without_applying_deltas();
        assert_eq!(f.view.preview_texture_count(), 4);
        assert_eq!(f.view.preview_texture_bytes(), 4 * 8 * 8 * 4);
        for t in &all[..4] {
            assert!(f.view.previews.contains_key(&t.path));
        }
        m.set_tables(Vec::new());
        f.run(&mut m).drop_without_applying_deltas();
        assert_eq!(
            (
                f.view.preview_texture_count(),
                f.view.preview_texture_bytes()
            ),
            (0, 0)
        );
    }
}
