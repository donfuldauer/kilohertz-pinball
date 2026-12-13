//! #118 KP-037, REQ-TBL-003 (SPEC §7: "The rule freeze of Gate A2 is lifted
//! for these tables until Gate A3 passes; then it applies again. Every rules
//! change ships its Wasm port (Subphase 6.3) in the same PR."), SPEC §3.4
//! parity rule: the Apex Circuit rules this PR changed (the autoplunger's
//! single strike, the right-orbit gate, the Apex Magnet armed only with
//! Overdrive Ready and disarmed with it) behave identically under the
//! shipped `rules.lua` and the committed `tables/apex_circuit/rules.wasm`.
//!
//! Two simulations with the same seed, one per backend, get the same
//! scripted switch traffic; after load and after every tick their applied
//! command queues ([`Simulation::last_commands`]) must be byte-identical,
//! and the run must actually take the plunge, gate and magnet paths (each
//! is asserted from the Wasm simulation's commands).

mod apex_support;
mod wasm_ports_support;

use apex_support::apex_bundle;
use pin_assets::IdKind;
use pin_sim::{SimConfig, Simulation};
use std::path::Path;
use wasm_ports_support::{
    TempDir, assert_same_last_commands, committed_wasm, on_big_stack, wasm_bundle,
};

const TABLE: &str = "apex_circuit";

/// What the scripted run saw in the Wasm simulation's commands
/// (REQ-TBL-003: the changed paths were exercised, not skipped).
#[derive(Debug, Default)]
struct Seen {
    /// `plunger_coil` pulses, with their lengths in ms.
    plunger_pulses: Vec<u16>,
    /// `apex_magnet` set to a power above zero.
    magnet_on: u32,
    /// `apex_magnet` set to zero.
    magnet_off: u32,
    /// Ticks from the last magnet-on to the following magnet-off.
    magnet_pulse_ticks: Vec<u64>,
    /// `orbit_gate_coil` held open / released.
    gate_open: u32,
    gate_closed: u32,
}

/// The Lua and the Wasm simulation of Apex Circuit stepped in lockstep;
/// every step compares the applied command queues byte for byte
/// (REQ-TBL-003, SPEC §3.4).
struct Pair {
    lua: Simulation,
    wasm: Simulation,
    bytes: (Vec<u8>, Vec<u8>),
    seen: Seen,
    plunger: u16,
    gate: u16,
    magnet: u16,
    last_on: Option<u64>,
}

impl Pair {
    /// Loads both bundles with the same seed and compares the `on_init`
    /// queues.
    fn load(lua_dir: &Path, wasm_dir: &Path, seed: u64) -> Self {
        let cfg = SimConfig {
            seed,
            ..SimConfig::default()
        };
        let lua = Simulation::load(lua_dir, cfg).expect("Lua bundle loads");
        let wasm = Simulation::load(wasm_dir, cfg).expect("Wasm bundle loads");
        let id = |k, n| {
            wasm.ids()
                .get(k, n)
                .unwrap_or_else(|| panic!("{n} is in the table"))
        };
        let plunger = id(IdKind::Coil, "plunger_coil");
        let gate = id(IdKind::Coil, "orbit_gate_coil");
        let magnet = id(IdKind::Magnet, "apex_magnet");
        let mut p = Self {
            lua,
            wasm,
            bytes: (Vec::new(), Vec::new()),
            seen: Seen::default(),
            plunger,
            gate,
            magnet,
            last_on: None,
        };
        assert_same_last_commands(&p.lua, &p.wasm, "on_init", &mut p.bytes);
        p
    }

    /// Advances both simulations `n` ticks, comparing the queues after
    /// each tick and recording the paths taken.
    fn advance(&mut self, n: u32) {
        for _ in 0..n {
            self.lua.advance(1);
            self.wasm.advance(1);
            let t = self.wasm.tick();
            assert_same_last_commands(&self.lua, &self.wasm, &format!("tick {t}"), &mut self.bytes);
            let q = self.wasm.last_commands();
            for &(c, ms) in &q.coil_pulses {
                if c.0 == self.plunger {
                    self.seen.plunger_pulses.push(ms);
                }
            }
            for &(c, on) in &q.coil_holds {
                if c.0 == self.gate {
                    if on {
                        self.seen.gate_open += 1;
                    } else {
                        self.seen.gate_closed += 1;
                    }
                }
            }
            for &(m, p) in &q.magnets {
                if m.0 == self.magnet {
                    if p > 0.0 {
                        self.seen.magnet_on += 1;
                        self.last_on = Some(t);
                    } else {
                        self.seen.magnet_off += 1;
                        if let Some(on) = self.last_on.take() {
                            self.seen.magnet_pulse_ticks.push(t - on);
                        }
                    }
                }
            }
        }
    }

    /// Closes switch `name` in both simulations for one tick, then releases
    /// it and lets `after` more ticks run.
    fn press(&mut self, name: &str, after: u32) {
        self.lua.set_switch(name, true).unwrap();
        self.wasm.set_switch(name, true).unwrap();
        self.advance(1);
        self.lua.release_switch(name).unwrap();
        self.wasm.release_switch(name).unwrap();
        self.advance(1 + after);
    }

    /// Lights Overdrive Ready (3 ramps on the ball), which arms the magnet.
    fn arm(&mut self) {
        for _ in 0..3 {
            self.press("ramp_made", 20);
        }
    }
}

/// REQ-TBL-003 (SPEC §7), SPEC §3.4: a scripted game on Apex Circuit gives
/// byte-identical command queues under `rules.lua` and the committed
/// `rules.wasm` after every tick, through the paths this PR changed:
///
/// * magnet: the lock-lane opto while disarmed does not energise the
///   magnet; armed (Overdrive Ready), it gets one 40 ms pulse; armed again
///   and disarmed (the action button collects Overdrive) mid-pulse, the
///   pulse stops at once; disarmed, the opto does nothing;
/// * gate: the right-orbit entry holds the orbit gate open and the
///   detector opto closes it behind the ball;
/// * plunge: the launch button gives exactly one 60 ms autoplunger pulse
///   once the ball rests on the tip, and the plunged ball runs up the
///   shooter lane.
///
/// The Wasm bundle is a copy of the Lua bundle whose `rules.wasm` is the
/// committed file (byte for byte), whose `table.toml` names it, and which
/// has no `rules.lua` at all, so it can only run the Wasm port.
#[test]
fn req_tbl_003_changed_apex_paths_match_under_lua_and_wasm() {
    let lua = apex_bundle().to_path_buf();
    let wasm_dir = TempDir::new("apex_wasm_parity");
    wasm_bundle(&lua, TABLE, wasm_dir.path());
    let w = wasm_dir.path();
    assert_eq!(
        std::fs::read(w.join("rules.wasm")).unwrap(),
        committed_wasm(TABLE),
        "the committed rules.wasm is the one in use"
    );
    let toml = std::fs::read_to_string(w.join("table.toml")).unwrap();
    assert!(toml.contains("script_entry = \"rules.wasm\""));
    assert!(!toml.contains("script_entry = \"rules.lua\""));
    std::fs::remove_file(w.join("rules.lua")).expect("the copy had rules.lua");
    let w = w.to_path_buf();
    let (seen, ball_y) = on_big_stack(move || {
        let mut p = Pair::load(&lua, &w, 0x0118);
        p.advance(10);
        p.press("start", 1500);
        assert_eq!(p.wasm.balls_in_play(), 1, "a ball is served");
        assert_eq!(p.lua.balls_in_play(), 1);

        // Magnet, disarmed: nothing.
        p.press("lock_lane", 100);
        assert_eq!(p.seen.magnet_on, 0, "disarmed magnet stayed off");
        // Armed: one 40 ms pulse.
        p.arm();
        p.press("lock_lane", 100);
        assert_eq!(p.seen.magnet_on, 1, "armed magnet pulsed: {:?}", p.seen);
        // MAGNET_PULSE = 40 ms counted from the opto's tick, which is the
        // first of the pulse: it stops 39 or 40 ticks after the on command.
        assert_eq!(p.seen.magnet_pulse_ticks.len(), 1, "{:?}", p.seen);
        assert!(
            (39..=40).contains(&p.seen.magnet_pulse_ticks[0]),
            "a 40 ms pulse: {:?}",
            p.seen
        );
        // Armed (Overdrive is still lit), a pulse running, then disarmed by
        // the action button: the pulse stops on that tick.
        p.press("lock_lane", 5);
        assert_eq!(p.seen.magnet_on, 2, "{:?}", p.seen);
        p.press("action", 100);
        assert_eq!(p.seen.magnet_pulse_ticks.len(), 2, "{:?}", p.seen);
        assert!(
            p.seen.magnet_pulse_ticks[1] < 39,
            "disarming cut the pulse short: {:?}",
            p.seen
        );
        // Disarmed: the opto does nothing.
        p.press("lock_lane", 100);
        assert_eq!(p.seen.magnet_on, 2, "disarmed magnet stayed off");

        // Gate: opened by the right-orbit entry, closed after the opto.
        p.press("right_orbit_entry", 10);
        assert_eq!(p.seen.gate_open, 1, "{:?}", p.seen);
        p.press("magnet_opto", 1000);
        assert!(p.seen.gate_closed >= 1, "{:?}", p.seen);

        // Plunge: one autoplunger pulse; the ball runs up the lane.
        assert!(p.seen.plunger_pulses.is_empty());
        p.press("launch", 1500);
        let h = p.wasm.ball_handles()[0];
        let y = p.wasm.ball(h).map_or(0.0, |b| b.position_m[1]);
        assert_eq!(p.lua.state_hash(), p.wasm.state_hash(), "same state");
        (p.seen, y)
    });
    println!("{seen:?}, ball y {ball_y:.3} m after the plunge");
    assert_eq!(seen.plunger_pulses, vec![60], "one 60 ms autoplunger pulse");
    assert!(
        ball_y > 0.5,
        "the plunged ball left the shooter lane bottom"
    );
}
