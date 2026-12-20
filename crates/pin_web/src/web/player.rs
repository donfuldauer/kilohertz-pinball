//! The page owns one canvas and one engine instance. A load validates into
//! local values before replacing the last playable table.
#![allow(unsafe_code)] // wasm-bindgen expansion, no handwritten unsafe code.

use super::tracks::Tracks;
use crate::engine::Engine;
use crate::frame::FrameLoop;
use crate::headless::{self, ParsedRecording, Player, RecordingKind, TickDigest};
use crate::input::pulse::Nudges;
use crate::renderer::BrowserRenderer;
use crate::ui::{Menu, SoundBank};
use arrayvec::ArrayVec;
use pin_app::mechanical_audio::Pickup;
use pin_assets::Vfs;
use pin_core::{FrameStateSnapshot, InputEvent, SimStep, SoundId};
use pin_sim::{SimConfig, Simulation};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace=performance,js_name=now)]
    fn now() -> f64;
}

fn err(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

// Keep contact transients in tick order. Rolling is a control, not a
// one-shot: only the most recent update (including a stop) is useful when
// the browser catches up multiple ticks before delivering the next quantum.
#[derive(Default)]
struct Mechanics {
    roll: Option<[u8; 4]>,
    impacts: ArrayVec<[u8; 4], 255>,
}

impl Mechanics {
    fn observe(&mut self, pickup: &mut Pickup, sim: &Simulation) {
        pickup.observe(sim, |cue| {
            if cue.0[0] == 0 {
                self.roll = Some(cue.0);
            } else {
                let _ = self.impacts.try_push(cue.0);
            }
        });
    }

    fn take(&mut self) -> Vec<u8> {
        let mut packet =
            Vec::with_capacity(4 * (self.impacts.len() + usize::from(self.roll.is_some())));
        if let Some(roll) = self.roll.take() {
            packet.extend_from_slice(&roll);
        }
        packet.extend_from_slice(self.impacts.as_slice().as_flattened());
        self.impacts.clear();
        packet
    }
}

// Preserve the per-tick sound commands even when many ticks precede one draw.
struct Ticks<'a> {
    sim: &'a mut Simulation,
    pickup: &'a mut Pickup,
    mechanics: &'a mut Mechanics,
    nudges: &'a mut Nudges,
    tracks: &'a mut Tracks,
    sounds: ArrayVec<(SoundId, f32), 1024>,
    scores: ArrayVec<(u8, i64, u64), 256>,
    persist: [Option<(i64, u64)>; pin_render::displays::MAX_PERSIST_KEYS],
    scenes: ArrayVec<(pin_core::SceneId, u64), 400>,
}

impl SimStep for Ticks<'_> {
    fn step_1ms(&mut self, tick: u64, inputs: &[InputEvent], out: &mut FrameStateSnapshot) {
        self.sim
            .step_1ms(tick, self.nudges.route(tick, inputs), out);
        let tick = self.sim.tick();
        self.mechanics.observe(self.pickup, self.sim);
        self.tracks.tick(tick, self.sim.display_scenes());
        for &(player, score) in self.sim.score_reports() {
            let _ = self.scores.try_push((player, score, tick));
        }
        for &(key, value) in &self.sim.last_commands().persist_writes {
            if let Some(slot) = self.persist.get_mut(usize::from(key.0)) {
                *slot = Some((value, tick));
            }
        }
        for &scene in self.sim.display_scenes() {
            let _ = self.scenes.try_push((scene, tick));
        }
        for &sound in self.sim.sound_commands() {
            if self.sounds.try_push(sound).is_err() {
                break;
            }
        }
    }
}

struct Table {
    engine: Engine,
    pickup: Pickup,
    mechanics: Mechanics,
    tracks: Tracks,
    initial: Vec<f32>,
    timing: FrameLoop,
    nudges: Nudges,
    vfs: Vfs,
}

fn display_tick(renderer: &mut BrowserRenderer, sim: &Simulation) {
    for &(player, score) in sim.score_reports() {
        renderer.score(player, score, sim.tick());
    }
    for &(key, value) in &sim.last_commands().persist_writes {
        renderer.persist(key, value, sim.tick());
    }
    for &scene in sim.display_scenes() {
        renderer.scene(scene, sim.tick());
    }
}

#[wasm_bindgen]
pub struct BrowserGame {
    renderer: BrowserRenderer,
    table: Option<Table>,
    allowed: bool,
    menu: Menu,
    audio: SoundBank,
    cues: Vec<f32>,
}

#[wasm_bindgen]
pub async fn create_game(canvas: web_sys::HtmlCanvasElement) -> Result<BrowserGame, JsValue> {
    let renderer = BrowserRenderer::new(canvas).await.map_err(err)?;
    Ok(BrowserGame {
        renderer,
        table: None,
        allowed: false,
        menu: Menu::default(),
        audio: SoundBank::default(),
        cues: Vec::new(),
    })
}

#[wasm_bindgen]
impl BrowserGame {
    pub fn self_test(&mut self) -> String {
        let verdict = crate::selftest::run(&mut now);
        self.allowed = verdict.player_bundles_allowed();
        verdict.summary()
    }

    pub fn allowed(&self) -> bool {
        self.allowed
    }

    pub fn load(&mut self, bytes: Vec<u8>, player: bool) -> Result<String, JsValue> {
        if player && !self.allowed {
            return Err(err("Self-test failed. Only included tables can be played."));
        }
        let vfs = crate::loader::open_zip(bytes).map_err(err)?;
        // Check even unused archive entries before allowing them into a player session.
        if player {
            for path in vfs.list() {
                vfs.read(&path).map_err(|e| err(format!("{path}: {e}")))?;
            }
        }
        let engine = Engine::from_vfs(&vfs, SimConfig::default()).map_err(err)?;
        let manifest = pin_assets::load_table(&vfs).map_err(err)?.manifest;
        let mut pickup = Pickup::new(&manifest);
        let title = manifest.meta.name;
        let timing = FrameLoop::live_cabinet(now()).map_err(err)?;
        let mut tracks = Tracks::new(self.renderer.load(&vfs).map_err(err)?);
        if let Some(visuals) = self.renderer.visuals() {
            let (lo, hi) = visuals.plan_bounds();
            pickup = pickup.with_bounds(lo[0], hi[0]);
        }
        let sim = engine.sim();
        tracks.tick(sim.tick(), sim.display_scenes());
        let initial = sim
            .sound_commands()
            .iter()
            .flat_map(|(id, gain)| [f32::from(id.get()), *gain])
            .collect();
        display_tick(&mut self.renderer, sim);
        self.table = Some(Table {
            engine,
            pickup,
            mechanics: Mechanics::default(),
            tracks,
            initial,
            timing,
            nudges: Nudges::new(),
            vfs,
        });
        self.audio = SoundBank::default();
        self.cues.clear();
        Ok(title)
    }

    /// Width and height of each physical apron print. Absent art has size zero.
    pub fn card_sizes(&self) -> Vec<u32> {
        let Some(visuals) = self.renderer.visuals() else {
            return vec![0; 4];
        };
        visuals
            .apron_cards()
            .into_iter()
            .flat_map(|image| image.map_or([0, 0], |im| [im.width, im.height]))
            .collect()
    }

    /// Already decoded art. No archive paths or URLs cross the JS boundary.
    pub fn card_rgba(&self, index: usize) -> Vec<u8> {
        self.renderer
            .visuals()
            .and_then(|v| v.apron_cards().get(index).copied().flatten())
            .map(|im| im.rgba8.to_vec())
            .unwrap_or_default()
    }

    pub fn visible(&mut self, visible: bool, time: f64) {
        if let Some(t) = &mut self.table {
            if !visible {
                t.nudges.cancel();
                t.mechanics = Mechanics::default();
            }
            t.timing.set_visible(visible, time);
        }
    }

    pub fn input(&mut self, name: &str, pressed: bool, time: f64) -> Result<(), JsValue> {
        let kind = crate::input::action(name, pressed).ok_or_else(|| err("unknown input"))?;
        if let Some(t) = &mut self.table {
            t.timing.push_input(time, kind).map_err(err)?;
        }
        Ok(())
    }

    pub fn step(&mut self, time: f64) -> Result<bool, JsValue> {
        let Some(t) = &mut self.table else {
            return Ok(false);
        };
        // Discard any cues left over while the audio context was muted.
        t.mechanics.roll = None;
        t.mechanics.impacts.clear();
        t.tracks.begin_frame();
        let mut ticks = Ticks {
            tracks: &mut t.tracks,
            sim: t.engine.sim_mut(),
            pickup: &mut t.pickup,
            mechanics: &mut t.mechanics,
            nudges: &mut t.nudges,
            sounds: ArrayVec::new(),
            scores: ArrayVec::new(),
            persist: [None; pin_render::displays::MAX_PERSIST_KEYS],
            scenes: ArrayVec::new(),
        };
        let report = t.timing.frame(&mut ticks, time, &mut now).map_err(err)?;
        self.cues.clear();
        for (player, score, tick) in ticks.scores {
            self.renderer.score(player, score, tick);
        }
        for (i, item) in ticks.persist.iter().enumerate() {
            if let Some((value, tick)) = *item {
                self.renderer
                    .persist(pin_core::PersistKey(i as u16), value, tick);
            }
        }
        for (scene, tick) in ticks.scenes {
            self.renderer.scene(scene, tick);
        }
        for (sound, gain) in ticks.sounds {
            self.cues.extend([f32::from(sound.get()), gain]);
        }
        if let Some(e) = ticks.sim.script_error() {
            return Err(err(format!("Tilt — {e}")));
        }
        Ok(report.too_slow)
    }

    pub fn draw(
        &mut self,
        width: u32,
        height: u32,
        camera: u32,
        quality: u32,
        pip: bool,
    ) -> Result<bool, JsValue> {
        let Some(t) = &self.table else {
            return Ok(false);
        };
        self.renderer
            .draw(
                t.engine.sim().snapshot(),
                width,
                height,
                camera,
                quality,
                pip,
            )
            .map_err(err)
    }

    /// Unsupported authored layers degrade independently of the playable table.
    pub fn media_warning(&self) -> String {
        self.renderer
            .visuals()
            .and_then(|v| {
                v.warnings.iter().find(|w| {
                    w.starts_with("display video ")
                        || w.starts_with("display scenes:")
                        || w.starts_with("display: at most 64 distinct video files")
                })
            })
            .cloned()
            .unwrap_or_default()
    }

    pub fn score(&self) -> String {
        self.table
            .as_ref()
            .and_then(|t| t.engine.sim().score(0))
            .unwrap_or_default()
            .to_string()
    }

    pub fn tick(&self) -> f64 {
        self.table.as_ref().map_or(0., |t| t.timing.tick() as f64)
    }

    pub fn angles(&self) -> Vec<f32> {
        self.table.as_ref().map_or_else(Vec::new, |t| {
            t.engine
                .sim()
                .snapshot()
                .flippers()
                .iter()
                .map(|f| f.angle_rad)
                .collect()
        })
    }

    pub fn decode(&mut self, rate: u32) -> Result<usize, JsValue> {
        let Some(t) = &mut self.table else {
            return Ok(0);
        };
        self.audio = SoundBank::load(&t.vfs, rate, &mut t.tracks.timeline).map_err(err)?;
        Ok(self.audio.len())
    }
    pub fn sound(&mut self, index: usize) -> Vec<f32> {
        self.audio.take(index)
    }
    /// Ordinary on_init triggers play exactly once, after gesture unlock.
    pub fn initial_cues(&mut self) -> Vec<f32> {
        self.table
            .as_mut()
            .map(|t| std::mem::take(&mut t.initial))
            .unwrap_or_default()
    }

    /// Resume rebuilds the active tracks after PCM registration, not on draw.
    pub fn tracks(&self, resume: bool) -> Vec<u8> {
        self.table
            .as_ref()
            .map(|t| t.tracks.packet(t.engine.sim().tick(), resume))
            .unwrap_or_default()
    }

    /// Drain one batch of packed mechanical cues. Draw retries never play them twice.
    pub fn mechanics(&mut self) -> Vec<u8> {
        self.table
            .as_mut()
            .map(|t| t.mechanics.take())
            .unwrap_or_default()
    }

    pub fn cues(&self) -> Vec<f32> {
        self.cues.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn event(
        &mut self,
        kind: &str,
        text: &str,
        down: bool,
        x: f32,
        y: f32,
        id: u32,
        touch: bool,
    ) {
        self.menu.event(kind, text, down, x, y, id, touch);
    }

    pub fn menu(
        &mut self,
        w: u32,
        h: u32,
        scale: f32,
        camera: u32,
        quality: u32,
        pip: bool,
    ) -> String {
        let (output, command) = self.menu.paint(w, h, scale, camera, quality, pip);
        self.renderer.set_overlay(&self.menu.ctx, output);
        command
    }

    // Drive the very same Player as the committed oracle. Yield after each
    // chunk so the browser presents real frames during the comparison.
    pub async fn replay_frames(
        &mut self,
        bytes: Vec<u8>,
        recording: Vec<u8>,
        kind: u8,
        next: js_sys::Function,
    ) -> Result<String, JsValue> {
        let kind = RecordingKind::from_u8(kind).ok_or_else(|| err("bad recording kind"))?;
        let rec = ParsedRecording::parse(&recording, kind).map_err(err)?;
        if rec.ticks() > 600_000 {
            return Err(err("recording too long"));
        }
        let vfs = crate::loader::open_zip(bytes).map_err(err)?;
        let mut engine = Engine::from_vfs(&vfs, rec.config()).map_err(err)?;
        let live = self.renderer.swap_table(None);
        let result = async {
            self.renderer.load(&vfs).map_err(err)?;
            let sim = engine.sim_mut();
            display_tick(&mut self.renderer, sim);
            let mut scratch = Vec::with_capacity(4096);
            let mut out = vec![TickDigest::of(sim, &mut scratch)];
            let mut player = Player::new(&rec);
            while !player.done(sim) {
                player.advance(sim).map_err(err)?;
                display_tick(&mut self.renderer, sim);
                out.push(TickDigest::of(sim, &mut scratch));
                if sim.tick().is_multiple_of(250) || player.done(sim) {
                    loop {
                        let submitted = self
                            .renderer
                            .draw(sim.snapshot(), 640, 360, 0, 0, false)
                            .map_err(err)?;
                        let promise = next.call0(&JsValue::NULL)?;
                        JsFuture::from(js_sys::Promise::resolve(&promise)).await?;
                        if submitted {
                            break;
                        }
                    }
                }
            }
            Ok(headless::format_digests(&out))
        }
        .await;
        self.renderer.swap_table(live);
        result
    }
}
