//! REQ-WEB-015 / REQ-WEB-022. No native window or audio output dependency.

use egui::{Event, Modifiers, TouchPhase, pos2, vec2};
use pin_audio::mixer::{DecodeBudget, decode_with_budget};
use pin_core::schema::table::SoundBus;

#[derive(Default)]
pub(crate) struct SoundBank(Vec<Vec<f32>>);

impl SoundBank {
    // Each sample is moved to JS exactly once, prefixed with the worklet
    // metadata (id, bus, channels). Ids are u16, represented exactly by f32.
    pub(crate) fn load(
        vfs: &pin_assets::Vfs,
        rate: u32,
        timeline: &mut pin_audio::scene::Scheduler,
    ) -> Result<Self, String> {
        if !(8000..=384000).contains(&rate) {
            return Err("unsupported browser sample rate".into());
        }
        let table = pin_assets::load_table(vfs).map_err(|e| e.to_string())?;
        let budget = DecodeBudget::new(DecodeBudget::WEB_BYTES);
        let mut bank = Vec::new();
        for def in table.manifest.sounds {
            let id = table.ids.sound(&def.id).ok_or("unknown sound")?;
            let bytes = vfs.read(&def.file).map_err(|e| e.to_string())?;
            let sample = decode_with_budget(&bytes, rate, &budget).map_err(|e| e.to_string())?;
            // The scheduling projection needs natural end times while
            // registration is pending or a user temporarily mutes audio.
            timeline.set_duration(
                id,
                (sample.frames() as u64 * 1000).div_ceil(u64::from(rate)),
            );
            let bus = match def.bus {
                SoundBus::Music => 0.,
                SoundBus::Callout => 1.,
                SoundBus::Sfx => 2.,
            };
            let mut pcm = Vec::with_capacity(sample.data().len() + 3);
            pcm.extend([f32::from(id.get()), bus, sample.channels() as f32]);
            pcm.extend_from_slice(sample.data());
            bank.push(pcm);
        }
        Ok(Self(bank))
    }
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
    pub(crate) fn take(&mut self, i: usize) -> Vec<f32> {
        self.0.get_mut(i).map(std::mem::take).unwrap_or_default()
    }
}

pub(crate) struct Menu {
    pub(crate) ctx: egui::Context,
    events: Vec<Event>,
    focused: bool,
}

impl Default for Menu {
    fn default() -> Self {
        // The browser menu uses proportional labels only. Reuse that face
        // for both families so neither artifact embeds the unused Hack TTF.
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::empty();
        // Same outlines, advances and glyph coverage, without the embedded
        // TrueType hint programs. See fonts/rebuild.py and the bundled UFL.
        const MENU_FACE: &[u8] = include_bytes!("fonts/UbuntuLight-derivative-Kilohertz.ttf");
        for (name, bytes) in [
            ("Ubuntu Light derivative Kilohertz", MENU_FACE),
            ("egui-icons", epaint_default_fonts::EGUI_ICONS),
        ] {
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_static(bytes).into());
            for family in fonts.families.values_mut() {
                family.push(name.into());
            }
        }
        ctx.set_fonts(fonts);
        Self {
            ctx,
            events: Vec::new(),
            focused: false,
        }
    }
}

impl Menu {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn event(
        &mut self,
        kind: &str,
        text: &str,
        down: bool,
        x: f32,
        y: f32,
        id: u32,
        touch: bool,
    ) {
        if self.events.len() >= 512 {
            return;
        }
        let modifiers = Modifiers::NONE;
        let pos = pos2(x, y);
        if touch {
            self.events.push(Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(u64::from(id)),
                phase: if kind == "move" {
                    TouchPhase::Move
                } else if kind == "cancel" {
                    TouchPhase::Cancel
                } else if down {
                    TouchPhase::Start
                } else {
                    TouchPhase::End
                },
                pos,
                force: None,
            });
        }
        match kind {
            "pointer" | "cancel" => self.events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: down,
                modifiers,
            }),
            "move" => self.events.push(Event::PointerMoved(pos)),
            "focus" => {
                self.focused = down;
                self.events.push(Event::WindowFocused(down));
            }
            "wheel" => self.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(-x, -y),
                phase: TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            }),
            "key" => {
                if let Some(key) = egui::Key::from_name(text) {
                    self.events.push(Event::Key {
                        key,
                        physical_key: None,
                        pressed: down,
                        repeat: false,
                        modifiers,
                    });
                }
                if down && text.chars().count() == 1 {
                    self.events.push(Event::Text(text.into()));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn paint(
        &mut self,
        w: u32,
        h: u32,
        scale: f32,
        camera: u32,
        quality: u32,
        pip: bool,
    ) -> (egui::FullOutput, String) {
        let size = vec2(w as f32, h as f32) / scale;
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events: std::mem::take(&mut self.events),
            focused: self.focused,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.native_pixels_per_point = Some(scale);
        }
        let mut command = String::new();
        let output = self.ctx.run_pass(input, |ctx| {
            egui::Window::new("Pinball menu")
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .resizable(false)
                .collapsible(false)
                .vscroll(true)
                .max_height((size.y - 80.).max(100.))
                .show(ctx, |ui| {
                    ui.spacing_mut().interact_size.y = 34.;
                    egui::Grid::new("catalog").show(ui, |ui| {
                        for (id, label, kind) in [
                            ("apex_circuit", "Apex Circuit", "Dot matrix"),
                            ("sky_deck", "Sky Deck", "Raised deck"),
                            ("feature_lab", "Feature Lab", "Backbox game"),
                            ("deep_current", "Deep Current", "Lower deck"),
                            ("penny_fair", "Penny Fair", "Pre-flipper"),
                            ("bell_garden", "Bell Garden", "Electromechanical"),
                            ("solar_relay", "Solar Relay", "Early solid state"),
                            ("night_post", "Night Post", "Alphanumeric"),
                            ("greybox", "Grey Box", "Test fixture"),
                            ("open", "Load bundle…", "Local file"),
                        ] {
                            if ui.button(label).clicked() {
                                command = id.to_owned();
                            }
                            ui.label(kind);
                            ui.end_row();
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Camera");
                        if ui.button("Previous").clicked() {
                            command = "previous".into();
                        }
                        ui.label(format!("{} / 12", camera + 1));
                        if ui.button("Next").clicked() {
                            command = "next".into();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Quality");
                        for (i, q) in ["Low", "Medium", "High"].iter().enumerate() {
                            if ui.selectable_label(i as u32 == quality, *q).clicked() {
                                command = (*q).into();
                            }
                        }
                    });
                    let mut show = pip;
                    if ui.checkbox(&mut show, "Picture in picture").changed() {
                        command = "pip".into();
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Input & display settings").clicked() {
                            command = "settings".into();
                        }
                        if ui.button("Resume").clicked() {
                            command = "resume".into();
                        }
                    });
                });
        });
        (output, command)
    }
}
