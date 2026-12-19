//! The same state machine as rules.lua, using the unextended Wasm host API.
use pin_guest_sdk::{self as pin, Kind, Rules};
const ATTRACT: i64 = 0;
const GAME: i64 = 1;
const OVER: i64 = 2;
/// Ball search starts after this long without a playfield switch, ms.
const SEARCH_AFTER: i64 = 6000;
/// Then it indexes the tower this often, ms.
const SEARCH_EVERY: i64 = 2000;
/// From the second ball until the first dive of a game, each ball starts
/// with the dive lit for this long, ms.
const LIT_FOR: i64 = 10000;
const CABINET: [&str; 8] = [
    "start",
    "launch",
    "action",
    "left_flipper",
    "right_flipper",
    "left_upper",
    "right_upper",
    "tilt",
];

fn key(name: &str) -> u16 {
    pin::persist_key(name).unwrap()
}
fn put(name: &str, v: i64) {
    pin::persist_set(key(name), v);
}
fn show(name: &str) {
    pin::show_scene(pin::id_of(Kind::Scene, name).unwrap());
}
fn hold(name: &str, on: bool) {
    pin::hold_coil(pin::coil(name).unwrap(), on);
}
fn pulse(name: &str, ms: u16) {
    pin::pulse_coil(pin::coil(name).unwrap(), ms);
}
fn lamp(name: &str, on: bool) {
    pin::set_lamp(pin::lamp(name).unwrap(), u8::from(on) as f32);
}
fn ping() {
    pin::play_sound(pin::sound("sfx_pass").unwrap(), 1.);
}

struct Game {
    state: i64,
    score: i64,
    ball: i64,
    dives: i64,
    mask: i64,
    diving: i64,
    open: i64,
    eject: i64,
    scene_until: i64,
    drain: i64,
    quiet: i64,
    /// The tick the ball-start dive goes out, or -1 when the gate is not on
    /// that timer.
    lit_until: i64,
    blob: [u8; 96],
}
impl Game {
    const NEW: Self = Self {
        state: ATTRACT,
        score: 0,
        ball: 0,
        dives: 0,
        mask: 0,
        diving: 0,
        open: 0,
        eject: -1,
        scene_until: -1,
        drain: -1,
        quiet: 0,
        lit_until: -1,
        blob: [0; 96],
    };
    fn gate(&mut self, on: bool) {
        self.open = on.into();
        self.lit_until = -1;
        hold("gate", on);
        lamp("dive", on);
    }
    fn level(&mut self, lower: bool) {
        self.diving = lower.into();
        self.gate(false);
        lamp("gi_dive_left", lower);
        lamp("gi_dive_right", lower);
        lamp("gi_surface_left", !lower);
        lamp("gi_surface_right", !lower);
        lamp("port", lower);
        lamp("starboard", lower);
    }
    fn status(&mut self, next: i64) {
        self.state = next;
        put("game_state", next);
        put("ball", self.ball);
    }
    fn update(&self) {
        put("mode:abyss", self.dives);
        put("progress", self.mask);
    }
    fn serve(&mut self) {
        self.ball += 1;
        self.mask = 0;
        self.quiet = pin::tick();
        self.status(GAME);
        self.update();
        self.level(false);
        hold("disk_on", true);
        if self.ball > 1 && self.dives == 0 {
            self.gate(true);
            self.lit_until = pin::tick() + LIT_FOR;
        }
        pin::spawn_ball(
            pin::id_of(Kind::Dispenser, "feed").unwrap(),
            pin::id_of(Kind::Profile, "standard_steel").unwrap(),
        );
    }
    fn finish(&mut self) {
        self.ball = 0;
        self.status(OVER);
        self.gate(false);
        hold("disk_on", false);
        put("games_played", pin::persist_get(key("games_played")) + 1);
        if self.score > pin::persist_get(key("high_score")) {
            put("high_score", self.score);
        }
        show("scene_game_over");
        self.scene_until = pin::tick() + 3400;
    }
    fn points(&mut self, n: i64) {
        self.score += n;
        put("award", n);
        pin::set_score(1, self.score);
    }
    fn descend(&mut self) {
        if self.diving == 0 {
            self.dives += 1;
            // The dive turns the tower to its next face.
            pulse("advance", 20);
            self.update();
            self.level(true);
            show("scene_dive");
            self.scene_until = -1;
        }
    }
    /// Ball search: see rules.lua.
    fn search(&mut self, t: i64) {
        if self.state != GAME {
            self.quiet = t;
            return;
        }
        let idle = t - self.quiet;
        if idle >= SEARCH_AFTER && (idle - SEARCH_AFTER) % SEARCH_EVERY == 0 {
            pulse("advance", 20);
        }
    }
    fn fields(&mut self) -> [&mut i64; 12] {
        [
            &mut self.state,
            &mut self.score,
            &mut self.ball,
            &mut self.dives,
            &mut self.mask,
            &mut self.diving,
            &mut self.open,
            &mut self.eject,
            &mut self.scene_until,
            &mut self.drain,
            &mut self.quiet,
            &mut self.lit_until,
        ]
    }
}
impl Rules for Game {
    fn on_init(&mut self) {
        self.status(ATTRACT);
        self.update();
        self.level(false);
        lamp("backglass_logo", true);
        show("scene_attract");
    }
    fn on_switch_edge(&mut self, id: u16, closed: bool) {
        if !closed {
            return;
        }
        let hit = |name: &str| pin::sw(name) == Some(id);
        if !CABINET.into_iter().any(hit) {
            self.quiet = pin::tick();
        }
        if hit("start") && self.state != GAME {
            self.ball = 0;
            self.score = 0;
            self.dives = 0;
            self.scene_until = -1;
            pin::set_score(1, 0);
            put("award", 0);
            show("scene_score");
            self.serve();
        } else if self.state == GAME {
            if hit("launch") {
                pulse("plunger_coil", 300);
            } else if hit("action") && self.diving == 0 && (self.open == 0 || self.lit_until >= 0) {
                self.gate(true);
            } else if hit("descent") {
                self.descend();
            } else if hit("cup") {
                self.eject = pin::tick() + 400;
            } else if hit("trough_1") || hit("trough_2") || hit("trough_3") {
                if self.drain != pin::tick() {
                    self.drain = pin::tick();
                    if self.ball < 3 {
                        self.serve();
                    } else {
                        self.finish();
                    }
                }
            } else if let Some(i) = ["face1", "face2", "face3", "face4"]
                .into_iter()
                .position(hit)
            {
                pulse("advance", 20);
                self.points((i as i64 + 1) * 1000);
                ping();
                self.gate(true);
            } else if let Some(i) = ["score01", "score02", "score03"].into_iter().position(hit) {
                pulse(["bumper_1_coil", "bumper_2_coil", "bumper_3_coil"][i], 20);
                self.descend();
                self.mask |= 1 << i;
                if self.mask == 7 {
                    self.mask = 0;
                    self.points(27500);
                    show("scene_award");
                    self.scene_until = pin::tick() + 1100;
                } else {
                    self.points(2500);
                    ping();
                }
                self.update();
            }
        }
    }
    fn on_tick(&mut self) {
        let t = pin::tick();
        self.search(t);
        if t == self.lit_until {
            self.gate(false);
        }
        if t == self.eject {
            self.eject = -1;
            pulse("lift", 20);
            self.level(false);
            show("scene_return");
            self.scene_until = t + 1100;
        }
        if t == self.scene_until {
            self.scene_until = -1;
            if self.state == OVER {
                self.status(ATTRACT);
                show("scene_attract");
            } else if self.state == GAME {
                show(if self.diving == 1 {
                    "scene_dive"
                } else {
                    "scene_score"
                });
            }
        }
    }
    fn save_state(&mut self) -> &[u8] {
        let words = self.fields().map(|n| *n);
        for (chunk, word) in self.blob.chunks_exact_mut(8).zip(words) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        &self.blob
    }
    fn restore_state(&mut self, blob: &[u8]) {
        if blob.len() != self.blob.len() {
            return;
        }
        for (field, chunk) in self.fields().into_iter().zip(blob.chunks_exact(8)) {
            *field = i64::from_le_bytes(chunk.try_into().unwrap());
        }
    }
}
pin_guest_sdk::export_rules!(Game = Game::NEW);
