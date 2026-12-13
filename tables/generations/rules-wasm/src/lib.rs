//! Wasm counterpart of common/rules.lua. The declared mode selects the game.
//! The host ABI and the simulation know only ordinary coils, switches and lamps.
use pin_guest_sdk::{self as pin, Kind, Rules};
const ATTRACT: i64 = 0;
const GAME: i64 = 1;
const OVER: i64 = 2;

#[derive(PartialEq, Clone, Copy)]
enum Era {
    Fair,
    Garden,
    Relay,
    Post,
}

impl Era {
    fn mode(self) -> &'static str {
        match self {
            Self::Fair => "mode:channel",
            Self::Garden => "mode:garden",
            Self::Relay => "mode:bank",
            Self::Post => "mode:delivery",
        }
    }

    fn sound(self) -> &'static str {
        match self {
            Self::Fair => "sfx_click",
            Self::Garden => "sfx_reel",
            Self::Relay => "sfx_beep",
            Self::Post => "sfx_route",
        }
    }
}

fn key(name: &str) -> u16 {
    pin::persist_key(name).unwrap()
}
fn put(name: &str, value: i64) {
    pin::persist_set(key(name), value);
}
fn show(name: &str) {
    pin::show_scene(pin::id_of(Kind::Scene, name).unwrap());
}
fn pulse(name: &str, ms: u16) {
    pin::pulse_coil(pin::coil(name).unwrap(), ms);
}

struct Game {
    era: Era,
    state: i64,
    score: i64,
    ball: i64,
    progress: i64,
    multiplier: i64,
    awards: i64,
    scene_until: i64,
    reset_at: i64,
    drain: i64,
    blob: [u8; 72],
}
impl Game {
    const NEW: Self = Self {
        era: Era::Fair,
        state: ATTRACT,
        score: 0,
        ball: 0,
        progress: 0,
        multiplier: 1,
        awards: 0,
        scene_until: -1,
        reset_at: -1,
        drain: -1,
        blob: [0; 72],
    };

    fn bind(&mut self) {
        self.era = [Era::Fair, Era::Garden, Era::Relay, Era::Post]
            .into_iter()
            .find(|e| pin::persist_key(e.mode()).is_some())
            .unwrap();
    }
    fn update(&self) {
        put("progress", self.progress);
        put("multiplier", self.multiplier);
        for (i, name) in ["lamp01", "lamp02", "lamp03"].into_iter().enumerate() {
            pin::set_lamp(pin::lamp(name).unwrap(), ((self.progress >> i) & 1) as f32);
        }
    }
    fn status(&mut self, state: i64) {
        self.state = state;
        put("game_state", state);
        put("ball", self.ball);
    }
    fn reset_bank(&mut self) {
        self.reset_at = -1;
        if self.era == Era::Relay {
            for coil in [
                "drop_reset_1_coil",
                "drop_reset_2_coil",
                "drop_reset_3_coil",
            ] {
                pulse(coil, 25);
            }
        }
    }
    fn serve(&mut self) {
        self.ball += 1;
        self.status(GAME);
        self.reset_bank();
        self.progress = 0;
        self.update();
        pin::spawn_ball(
            pin::id_of(Kind::Dispenser, "feed").unwrap(),
            pin::id_of(Kind::Profile, "standard_steel").unwrap(),
        );
    }
    fn finish(&mut self) {
        self.ball = 0;
        self.status(OVER);
        put("games_played", pin::persist_get(key("games_played")) + 1);
        if self.score > pin::persist_get(key("high_score")) {
            put("high_score", self.score);
        }
        show("scene_game_over");
        self.scene_until = pin::tick() + 3400;
    }
    fn hit(&mut self, i: usize) {
        let (mut points, mut bonus) = (0, 0);
        let bit = 1 << i;
        match self.era {
            Era::Fair => {
                self.progress = bit;
                bonus = [10, 25, 50][i];
            }
            Era::Garden | Era::Relay => {
                if self.era == Era::Garden {
                    pulse(["bumper_1_coil", "bumper_2_coil", "bumper_3_coil"][i], 20);
                    points = 100;
                } else {
                    points = 1000 * self.multiplier;
                }
                self.progress |= bit;
                if self.progress == 7 {
                    self.progress = 0;
                    if self.era == Era::Garden {
                        bonus = 500;
                    } else {
                        bonus = 5000;
                        self.multiplier = (self.multiplier + 1).min(5);
                        self.reset_at = pin::tick() + 300;
                    }
                }
            }
            Era::Post => {
                if self.progress == bit - 1 || i == 0 {
                    self.progress = bit * 2 - 1;
                    points = 5000;
                    if i == 2 {
                        self.progress = 0;
                        bonus = 25000;
                    }
                } else {
                    self.progress = 0;
                }
            }
        }
        self.update();
        if bonus > 0 {
            self.awards += 1;
            put(self.era.mode(), self.awards);
            put("award", bonus);
            show("scene_award");
            self.scene_until = pin::tick() + if self.era == Era::Post { 6500 } else { 2200 };
        } else {
            pin::play_sound(pin::sound(self.era.sound()).unwrap(), 1.0);
        }
        self.score += points + bonus;
        pin::set_score(1, self.score);
    }
}
impl Rules for Game {
    fn on_init(&mut self) {
        self.bind();
        self.status(ATTRACT);
        put(self.era.mode(), 0);
        put("award", 0);
        pin::set_lamp(pin::lamp("backglass_logo").unwrap(), 1.0);
        self.update();
        show("scene_attract");
    }
    fn on_switch_edge(&mut self, id: u16, closed: bool) {
        if !closed {
            return;
        }
        if pin::sw("start") == Some(id) && self.state != GAME {
            self.ball = 0;
            self.score = 0;
            self.awards = 0;
            self.multiplier = 1;
            self.scene_until = -1;
            pin::set_score(1, 0);
            put(self.era.mode(), 0);
            put("award", 0);
            show("scene_score");
            self.serve();
        } else if self.state == GAME {
            if pin::sw("launch") == Some(id) {
                pulse("plunger_coil", 300);
            } else if ["trough_1", "trough_2", "trough_3"]
                .iter()
                .any(|name| pin::sw(name) == Some(id))
            {
                if self.drain != pin::tick() {
                    self.drain = pin::tick();
                    if self.ball < 3 {
                        self.serve();
                    } else {
                        self.finish();
                    }
                }
            } else if let Some(i) = ["score01", "score02", "score03"]
                .iter()
                .position(|name| pin::sw(name) == Some(id))
            {
                self.hit(i);
            }
        }
    }
    fn on_tick(&mut self) {
        let t = pin::tick();
        if t == self.reset_at {
            self.reset_bank();
        }
        if t == self.scene_until {
            self.scene_until = -1;
            if self.state == OVER {
                self.status(ATTRACT);
                show("scene_attract");
            } else if self.state == GAME {
                show("scene_score");
            }
        }
    }
    fn save_state(&mut self) -> &[u8] {
        for (chunk, word) in self.blob.chunks_exact_mut(8).zip([
            self.state,
            self.score,
            self.ball,
            self.progress,
            self.multiplier,
            self.awards,
            self.scene_until,
            self.reset_at,
            self.drain,
        ]) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        &self.blob
    }
    fn restore_state(&mut self, blob: &[u8]) {
        self.bind();
        if blob.len() != self.blob.len() {
            return;
        }
        for (field, chunk) in [
            &mut self.state,
            &mut self.score,
            &mut self.ball,
            &mut self.progress,
            &mut self.multiplier,
            &mut self.awards,
            &mut self.scene_until,
            &mut self.reset_at,
            &mut self.drain,
        ]
        .into_iter()
        .zip(blob.chunks_exact(8))
        {
            *field = i64::from_le_bytes(chunk.try_into().unwrap());
        }
    }
}
pin_guest_sdk::export_rules!(Game = Game::NEW);
