//! Subphase 2.5 integration obligations: the mechs 2.4 leaves inert are wired
//! by the simulation: a gate's colliders open while its coil is held, a diverter's
//! `<id>` colliders are solid only while it is on, and a `newton_ball`
//! becomes a captive ball whose switch closes once per strike.
//!
//! The fixture's glb names its two posts `posts[0]` and `posts[1]`, so a gate
//! mech named `posts[0]` and a diverter named `posts[1]` bind to them.

mod sim_support;

use pin_core::SimStep;
use pin_core::input::{CabinetAxis, InputEvent};
use pin_sim::replay::{GameOp, GameRecording};
use pin_sim::{SimConfig, Simulation};
use sim_support::*;

const EXTRA: &str = r#"
[[coils]]
id = "gate_coil"
number = 4
kind = "kicker"

[[switches]]
id = "gate_sw"
number = 20
kind = "leaf"
layer = 0

[[switches]]
id = "newton_sw"
number = 21
kind = "target"
layer = 0

[[mechs]]
id = "posts[0]"
kind = "gate"
coil = "gate_coil"
switch = "gate_sw"
position = [140.0, 760.0, 0.0]

[[mechs]]
id = "posts[1]"
kind = "diverter"
position = [374.0, 760.0, 0.0]

[[mechs]]
id = "newton"
kind = "newton_ball"
switch = "newton_sw"
position = [257.0, 300.0, 0.0]
angle_deg = 90.0
length = 50.0
"#;

fn bundle(tag: &str, rules: &str) -> ScratchDir {
    let table = fixture_table_toml() + EXTRA;
    fixture_variant(
        tag,
        &[
            ("table.toml", Some(table.as_bytes())),
            ("rules.lua", Some(rules.as_bytes())),
        ],
    )
}

/// Rolls a ball straight at the post at `x` (centre line) and returns its
/// position after 120 ticks.
fn roll_at_post(sim: &mut Simulation, x: f32) -> [f32; 3] {
    let h = sim
        .spawn_ball("standard_steel", [x, 0.80, 0.0135], [0.0, -1.0, 0.0])
        .unwrap();
    sim.advance(120);
    sim.ball(h).expect("ball still on the table").position_m
}

fn passed(p: [f32; 3], x: f32) -> bool {
    p[1] < 0.72 && (p[0] - x).abs() < 0.002
}

#[test]
fn closed_gate_and_off_diverter() {
    let b = bundle("mech_idle", "function on_tick() end\n");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        assert_eq!(sim.switch_closed("gate_sw"), Some(false));
        // The gate's post is solid: the ball bounces off it.
        let p = roll_at_post(&mut sim, 0.140);
        assert!(!passed(p, 0.140), "closed gate let the ball through: {p:?}");
        // The diverter is off, so its `<id>` collider is disabled.
        let p = roll_at_post(&mut sim, 0.374);
        assert!(passed(p, 0.374), "off diverter blocked the ball: {p:?}");
    });
}

#[test]
fn held_gate_opens_and_diverter_on_blocks() {
    let rules = r#"
function on_init()
  pinball.hold_coil(pinball.coil.gate_coil, true)
  pinball.set_diverter(pinball.diverter["posts[1]"], true)
end
function on_tick() end
"#;
    let b = bundle("mech_driven", rules);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(1);
        assert!(!sim.script_faulted(), "{:?}", sim.script_error());
        assert_eq!(
            sim.switch_closed("gate_sw"),
            Some(true),
            "gate switch reads open"
        );
        let p = roll_at_post(&mut sim, 0.140);
        assert!(passed(p, 0.140), "open gate blocked the ball: {p:?}");
        let p = roll_at_post(&mut sim, 0.374);
        assert!(!passed(p, 0.374), "diverter on let the ball through: {p:?}");
    });
}

#[test]
fn gate_pulse_opens_for_its_duration() {
    let rules = r#"
function on_tick()
  if pinball.tick() == 2 then pinball.pulse_coil(pinball.coil.gate_coil, 30) end
end
"#;
    let b = bundle("mech_pulse", rules);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(2);
        assert_eq!(sim.switch_closed("gate_sw"), Some(true));
        assert!(
            !sim.haptic_events().is_empty(),
            "a coil pulse is a haptic event"
        );
        sim.advance(30);
        assert_eq!(sim.switch_closed("gate_sw"), Some(false));
        assert_eq!(sim.switch_hits("gate_sw"), Some(1));
    });
}

#[test]
fn newton_ball_switch_closes_when_struck() {
    let b = bundle("mech_newton", "function on_tick() end\n");
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(20);
        assert_eq!(
            sim.switch_hits("newton_sw"),
            Some(0),
            "captive ball at rest"
        );
        // Strike the captive ball (path from y = 300 mm up the table) from below.
        sim.spawn_ball("standard_steel", [0.257, 0.24, 0.0135], [0.0, 1.5, 0.0])
            .unwrap();
        sim.advance(200);
        assert!(sim.switch_hits("newton_sw").unwrap() >= 1);
        assert_eq!(sim.solver().newton_chain_count(), 1);
    });
}

/// The bundle with idle rules on a playfield mounted at `pitch_deg` (the
/// default cabinet's body is level).
fn pitched(tag: &str, pitch_deg: f32) -> ScratchDir {
    let table: String = (fixture_table_toml() + EXTRA)
        .lines()
        .map(|l| {
            if l.trim_start().starts_with("pitch_deg") {
                format!("pitch_deg = {pitch_deg:?}\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    let cabinet = format!(
        "schema_version = 1\npreset = \"classic_standard\"\n[mount]\npitch_deg = {pitch_deg:?}\n"
    );
    fixture_variant(
        tag,
        &[
            ("table.toml", Some(table.as_bytes())),
            ("rules.lua", Some(b"function on_tick() end\n")),
            ("cabinet.toml", Some(cabinet.as_bytes())),
        ],
    )
}

/// Rolls a ball at speed `v` into the captive ball from below and takes it
/// away as soon as the captive ball moves.
fn strike_captive(sim: &mut Simulation, v: f32) {
    let h = sim
        .spawn_ball("standard_steel", [0.257, 0.270, 0.0135], [0.0, v, 0.0])
        .unwrap();
    let before = captive_speed(sim);
    let mut n = 0;
    while captive_speed(sim) < before + 0.05 {
        sim.advance(1);
        n += 1;
        assert!(n < 200, "never struck");
    }
    assert!(sim.remove_ball(h));
}

fn captive_speed(sim: &Simulation) -> f32 {
    sim.solver().newton_chain(0).ball_speed(0)
}

/// Up a pitched table the captive ball slows to a stop, rolls back and
/// rebounds off its near stop: one strike all the same.
#[test]
fn one_strike_closes_the_captive_ball_switch_once() {
    let b = pitched("mech_newton_once", 6.5);
    on_sim_thread(move || {
        for v in [0.3f32, 0.4, 0.5, 0.7, 1.0, 1.5] {
            let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
            sim.advance(50);
            for strike in 1..=2 {
                strike_captive(&mut sim, v);
                assert_eq!(sim.switch_closed("newton_sw"), Some(true));
                sim.advance(3000);
                assert_eq!(sim.switch_hits("newton_sw"), Some(strike), "striker {v}");
                assert_eq!(sim.switch_closed("newton_sw"), Some(false), "striker {v}");
            }
        }
    });
}

/// A second strike while the captive ball still moves joins the first.
#[test]
fn restriking_a_moving_captive_ball_stays_one_closure() {
    let b = pitched("mech_newton_restrike", 6.5);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(50);
        strike_captive(&mut sim, 0.5);
        // On its way back down.
        while captive_speed(&sim) > -0.1 {
            sim.advance(1);
        }
        strike_captive(&mut sim, 0.5);
        sim.advance(3000);
        assert_eq!(sim.switch_hits("newton_sw"), Some(1));
        assert_eq!(sim.switch_closed("newton_sw"), Some(false));
    });
}

/// A hard strike rebounds for well over a second; the switch opens before
/// that, and a new strike during the last rebounds counts.
#[test]
fn a_later_strike_counts_while_the_captive_ball_still_rebounds() {
    let b = pitched("mech_newton_later", 6.5);
    on_sim_thread(move || {
        for v in [0.5f32, 1.2, 2.0, 3.0] {
            let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
            sim.advance(50);
            strike_captive(&mut sim, v);
            sim.advance(700);
            assert_eq!(sim.switch_closed("newton_sw"), Some(false), "striker {v}");
            strike_captive(&mut sim, 3.0);
            sim.advance(3000);
            assert_eq!(sim.switch_hits("newton_sw"), Some(2), "striker {v}");
        }
    });
}

/// Nothing rolls the captive ball back on a level table: its switch opens
/// where the ball slows down, and the next strike counts.
#[test]
fn captive_ball_switch_opens_on_a_level_table() {
    let b = pitched("mech_newton_level", 0.0);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        assert_eq!(sim.solver().config().gravity.y, 0.0);
        sim.advance(50);
        strike_captive(&mut sim, 0.5);
        assert_eq!(sim.switch_closed("newton_sw"), Some(true));
        sim.advance(10_000);
        assert_eq!(sim.switch_hits("newton_sw"), Some(1));
        assert_eq!(sim.switch_closed("newton_sw"), Some(false));
    });
}

/// A free ball stuck below the raised captive ball keeps it from rolling
/// home: the switch must not stay closed for as long as it is stuck.
#[test]
fn captive_ball_switch_opens_when_the_ball_is_held_away_from_home() {
    let b = pitched("mech_newton_blocked", 6.5);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(50);
        strike_captive(&mut sim, 0.7);
        while sim.solver().newton_chain(0).ball_position(0).y < 0.315 {
            sim.advance(1);
        }
        let mut last = None;
        for _ in 0..1000 {
            // A fresh resting ball in the same place every tick.
            if let Some(h) = last.take() {
                sim.remove_ball(h);
            }
            last = sim
                .spawn_ball("standard_steel", [0.257, 0.285, 0.0135], [0.0; 3])
                .ok();
            sim.advance(1);
        }
        let y = sim.solver().newton_chain(0).ball_position(0).y;
        assert!(y > 0.308, "still held up: {y}");
        assert_eq!(sim.switch_hits("newton_sw"), Some(1));
        assert_eq!(sim.switch_closed("newton_sw"), Some(false));
    });
}

/// A cabinet jerked down the table for `ticks` at `deflection` of full
/// nudge travel: the free ball's and the captive ball's speed changes.
fn jerk_down(sim: &mut Simulation, deflection: f32, ticks: u32) -> (f32, f32) {
    let free = sim
        .spawn_ball("standard_steel", [0.15, 0.30, 0.0135], [0.0; 3])
        .unwrap();
    sim.advance(1);
    let v0 = sim.ball(free).unwrap().velocity_m_s[1];
    let mut out = *sim.snapshot();
    for _ in 0..ticks {
        let t = sim.tick() + 1;
        let ev = InputEvent::axis(t * 1_000_000 - 500_000, CabinetAxis::NudgeY, -deflection);
        sim.step_1ms(t, &[ev], &mut out);
    }
    let dv = sim.ball(free).unwrap().velocity_m_s[1] - v0;
    let captive = captive_speed(sim);
    let t = sim.tick() + 1;
    let ev = InputEvent::axis(t * 1_000_000 - 500_000, CabinetAxis::NudgeY, 0.0);
    sim.step_1ms(t, &[ev], &mut out);
    sim.remove_ball(free);
    (dv, captive)
}

/// The captive ball feels a nudge along its path like a free ball does.
#[test]
fn nudge_moves_the_captive_ball_like_a_free_ball() {
    let b = pitched("mech_newton_nudge", 6.5);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(50);
        let (free, captive) = jerk_down(&mut sim, 1.0, 5);
        assert!(free > 0.1, "the free ball felt the nudge ({free})");
        assert!((captive - free).abs() < 0.02, "{captive} vs {free}");
        // Hard enough to throw the captive ball: one closure.
        sim.advance(3000);
        assert_eq!(sim.switch_hits("newton_sw"), Some(1));
        assert_eq!(sim.switch_closed("newton_sw"), Some(false));
    });
}

/// One tick of half deflection (the autoplay bot's nudge) moves the captive
/// ball too little to close its switch, even along its path.
#[test]
fn a_small_nudge_does_not_close_the_captive_ball_switch() {
    let b = pitched("mech_newton_small_nudge", 6.5);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        sim.advance(50);
        let (_, captive) = jerk_down(&mut sim, 0.5, 1);
        assert!(captive > 0.01, "it moved: {captive}");
        sim.advance(1000);
        assert_eq!(sim.switch_hits("newton_sw"), Some(0));
    });
}

/// A trough on layer 1 behind a 0 -> 1 layer transition. A ball that enters
/// both in one tick drains, and the trough switch still closes in that tick
/// (the drain uses the ball's final layer; so does the trough switch).
const UPPER_TROUGH: &str = r#"
[[switches]]
id = "upper_trough"
number = 22
kind = "trough"
layer = 1
position = [440.0, 600.0, 0.0]
radius = 20.0

[[layer_transitions]]
id = "to_upper"
from_layer = 0
to_layer = 1
zone = { min = [420.0, 580.0, -50.0], max = [460.0, 620.0, 100.0] }
"#;

#[test]
fn trough_closes_when_a_ball_drains_across_a_layer_transition() {
    let table = fixture_table_toml() + UPPER_TROUGH;
    let dir = fixture_variant("upper_trough", &[("table.toml", Some(table.as_bytes()))]);
    let path = dir.to_path_buf();
    on_sim_thread(move || {
        let mut sim = Simulation::load(&path, SimConfig::default()).unwrap();
        let drained = sim.counters().balls_drained;
        // 0.5 mm short of the zone, 1 m/s up the table (1 mm per tick).
        let h = sim
            .spawn_ball("standard_steel", [0.440, 0.5795, 0.0135], [0.0, 1.0, 0.0])
            .unwrap();
        assert_eq!(sim.switch_closed("upper_trough"), Some(false));
        sim.advance(1);
        assert!(sim.ball(h).is_none(), "the ball drained");
        assert_eq!(sim.counters().balls_drained, drained + 1);
        assert_eq!(sim.switch_closed("upper_trough"), Some(true));
        assert_eq!(sim.switch_hits("upper_trough"), Some(1));
        sim.advance(1);
        assert_eq!(sim.switch_closed("upper_trough"), Some(false));
    });
    drop(dir);
}

/// An automatic Thing Flip (no script coil command) energises the flipper
/// in `FlipperSet::step_tick`; its rising edge is a haptic impulse from the
/// flipper's coil like any commanded flip.
#[test]
fn automatic_thing_flip_is_a_haptic_event() {
    let staging = "[flippers.staging]\ntype = \"DedicatedButton\"\ninput = \"left_flipper\"";
    let toml = fixture_table_toml();
    assert!(toml.contains(staging));
    let toml = toml.replacen(
        staging,
        "[flippers.staging]\ntype = \"AutoSensorThingFlip\"\n\
         trigger_switch = \"center_rollover\"\ndelay_ms = 2.0\nhold_duration_ms = 30.0",
        1,
    );
    let dir = fixture_variant(
        "thing_flip_haptic",
        &[
            ("table.toml", Some(toml.as_bytes())),
            ("rules.lua", Some(b"function on_tick() end\n")),
        ],
    );
    on_sim_thread(move || {
        let mut sim = Simulation::load(&dir, SimConfig::default()).unwrap();
        sim.advance(5);
        assert!(sim.haptic_events().is_empty());
        sim.set_switch("center_rollover", true).unwrap();
        let mut seen = Vec::new();
        let mut raised = false;
        for _ in 0..20 {
            sim.advance(1);
            seen.extend(sim.haptic_events().iter().map(|h| (h.tick, h.source)));
            raised |= sim.flipper("lower_left").unwrap().0 > 0.0;
        }
        assert!(raised, "the Thing Flip raised the bat");
        // `left_flipper_coil` is coil 1.
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].1, 1, "{seen:?}");
    });
}

/// Nudges in one tick add up. A recorded game may hold any finite nudge, so
/// the sum must not overflow: it would leave the captive ball (which, unlike
/// a free ball, cannot escape and be removed) in a non-finite state for good.
#[test]
fn huge_nudges_in_one_tick_leave_the_captive_ball_and_tilt_bob_finite() {
    let b = bundle("mech_huge_nudges", "function on_tick() end\n");
    on_sim_thread(move || {
        for dv in [
            [f32::MAX, 0.0, 0.0],
            [0.0, -f32::MAX, 0.0],
            [f32::MAX, f32::MAX, -f32::MAX],
        ] {
            let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
            let mut rec = GameRecording::new(sim.config().seed, sim.table_hash());
            rec.ticks = 100;
            for tick in [10, 10, 11, 12] {
                rec.ops.push((tick, GameOp::Nudge { dv }));
            }
            let rec = GameRecording::from_bytes(&rec.to_bytes()).expect("a valid recording");
            GameRecording::play(&mut sim, &rec).unwrap();
            let chain = sim.solver().newton_chain(0);
            let (t, speed) = (chain.ball_t(0), chain.ball_speed(0));
            assert!(t.is_finite() && speed.is_finite(), "{dv:?}: {t} {speed}");
            let bob = sim.mech_set().tilt_bob();
            assert!(bob.offset().is_finite(), "{dv:?}: {:?}", bob.offset());
            assert!(bob.velocity().is_finite(), "{dv:?}: {:?}", bob.velocity());
        }
    });
}

/// `(tick, source)` of every haptic event of the first `ticks` ticks.
fn haptic_sources(tag: &str, rules: &str, ticks: usize) -> Vec<(u64, u16)> {
    let b = bundle(tag, rules);
    on_sim_thread(move || {
        let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
        let mut seen = Vec::new();
        for _ in 0..ticks {
            sim.advance(1);
            seen.extend(sim.haptic_events().iter().map(|h| (h.tick, h.source)));
        }
        assert!(!sim.script_faulted(), "{:?}", sim.script_error());
        seen
    })
}

// `left_flipper_coil` is coil 1, `gate_coil` coil 4.

#[test]
fn commanded_flip_is_one_haptic_event() {
    for (tag, call) in [
        ("flip_pulse", "pinball.pulse_coil(c, 40)"),
        ("flip_hold", "pinball.hold_coil(c, true)"),
    ] {
        let rules = format!(
            "function on_tick()\n  local c = pinball.coil.left_flipper_coil\n  \
             if pinball.tick() == 5 then {call} end\nend\n"
        );
        assert_eq!(haptic_sources(tag, &rules, 100), [(5, 1)], "{call}");
    }
}

#[test]
fn holding_a_held_coil_is_no_haptic_event_until_it_was_released() {
    let rules = r#"
function on_tick()
  local t, c = pinball.tick(), pinball.coil.gate_coil
  if t == 10 then
    pinball.hold_coil(c, false)
  elseif t == 15 then
    -- Released and held again before the physics: the coil never went off.
    pinball.hold_coil(c, false)
    pinball.hold_coil(c, true)
  else
    pinball.hold_coil(c, true)
  end
end
"#;
    assert_eq!(haptic_sources("rehold", rules, 20), [(1, 4), (11, 4)]);
}

#[test]
fn pulse_and_hold_of_a_coil_in_one_tick_is_one_haptic_event() {
    let rules = r#"
function on_tick()
  if pinball.tick() == 3 then
    pinball.pulse_coil(pinball.coil.gate_coil, 30)
    pinball.hold_coil(pinball.coil.gate_coil, true)
  end
end
"#;
    assert_eq!(haptic_sources("pulse_hold", rules, 50), [(3, 4)]);
}

#[test]
fn newton_ball_path_length_is_checked_at_load() {
    for (length, ok) in [
        ("5000.0", true),
        ("0.0", false),
        ("-50.0", false),
        ("1.0e30", false),
    ] {
        let table = (fixture_table_toml() + EXTRA)
            .replace("length = 50.0\n", &format!("length = {length}\n"));
        let b = fixture_variant("newton_length", &[("table.toml", Some(table.as_bytes()))]);
        on_sim_thread(move || {
            let r = Simulation::load(&b, SimConfig::default());
            assert_eq!(r.is_ok(), ok, "length {length}: {:?}", r.err());
        });
    }
}
