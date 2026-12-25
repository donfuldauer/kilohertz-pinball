//! Black-box spec tests of issue #651 (KP-270), the ball search, on fixture
//! tables: the exclusions, the timing, several resting balls, what a pulse
//! may drive, determinism, allocations, the stuck-ball detector and a
//! property test.
//!
//! Only the public `pin_sim` API is used. Simulated time only.
//!
//! Most tests load the grey-box fixture in attract mode, where its rules
//! drive no coil and score nothing. "Pinned" means that the ball is put back
//! to one point at rest before every tick, so that nothing but the search
//! can end the rest.

mod generation_support;
mod sim_support;

use generation_support::copy_bundle;
use pin_core::input::{CabinetInput, InputEvent};
use pin_core::schema::table::{CoilKind, TableManifest};
use pin_core::sim::{SimStep, tick_end_ns};
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_sim::alloc_guard::{CountingAlloc, count_allocs_split, is_installed};
use pin_sim::autoplay::{
    Finding, FindingKind, GameEnd, GameMonitor, SoakConfig, SoakReport, TableInfo, run_soak,
    run_soak_recording,
};
use pin_sim::ball_search::{
    PULSE_INTERVAL_TICKS, PULSE_MS, REST_TICKS, RETURN_SPACING_TICKS, RETURN_TICKS,
};
use pin_sim::load::BundleSnapshot;
use pin_sim::replay::{Recorder, Recording, replay, replay_game};
use pin_sim::{BallHandle, SimConfig, Simulation};
use proptest::prelude::*;
use sim_support::{ScratchDir, on_sim_thread, scratch_dir};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const STEEL: &str = "standard_steel";
const GLO: &str = "uv_globall";
const CERAMIC: &str = "ceramic_powerball";

/// How long every exclusion is held.
const HOLD_TICKS: u64 = 40_000;
/// How far a return may lie from [`RETURN_TICKS`].
const SLACK: u64 = 2;
/// The most time between two returns when nothing blocks the exit.
const NEXT_RETURN_LIMIT: u64 = 5_000;

/// Open spots of the grey box, mm: clear of every mech, magnet and zone.
const OPEN: [[f32; 2]; 3] = [[258.0, 650.0], [60.0, 430.0], [258.0, 400.0]];
/// A ball placed here settles by itself against `walls[10]` below the ramp
/// lane, mm.
const POCKET: [f32; 2] = [456.0, 416.0];
/// A ball placed here settles by itself on top of `bumper_3`, mm.
const ON_BUMPER: [f32; 2] = [258.0, 839.0];

fn greybox() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/autoplay/greybox_452eedf")
}

fn snapshot() -> &'static BundleSnapshot {
    static SNAP: OnceLock<BundleSnapshot> = OnceLock::new();
    SNAP.get_or_init(|| BundleSnapshot::capture(&greybox()).expect("capture the grey box"))
}

fn load() -> Simulation {
    Simulation::load_snapshot(snapshot(), SimConfig::default()).expect("load the grey box")
}

/// A copy of the grey box with `from` replaced by `to` once in each
/// `(file, from, to)`.
fn variant(tag: &str, edits: &[(&str, &str, &str)]) -> ScratchDir {
    let dir = scratch_dir(tag);
    copy_bundle(&greybox(), &dir);
    for (file, from, to) in edits {
        let p = dir.join(file);
        let text = std::fs::read_to_string(&p)
            .expect("fixture file")
            .replace("\r\n", "\n");
        assert_eq!(text.matches(from).count(), 1, "{file}: {from:?}");
        std::fs::write(&p, text.replace(from, to)).expect("write variant");
    }
    dir
}

/// The grey box with `lock_magnet` on for good.
fn magnet_bundle() -> ScratchDir {
    variant(
        "kp270_magnet",
        &[(
            "rules.lua",
            "function on_tick()\n  bind_ids()\n",
            "function on_tick()\n  bind_ids()\n  pinball.set_magnet(mag, 1)\n",
        )],
    )
}

/// The grey box whose rules serve every ball into [`POCKET`]: a game that
/// jams on every ball. `feed` stays the shooter-lane dispenser.
fn jam_bundle() -> ScratchDir {
    variant(
        "kp270_jam",
        &[
            (
                "rules.lua",
                "disp_feed = pinball.dispenser.feed",
                "disp_feed = pinball.dispenser.jam",
            ),
            (
                "table.toml",
                "[[mechs]]\nid = \"sling_left\"\n",
                "[[dispensers]]\nid = \"jam\"\nnumber = 2\n\
                 exit_position = [456.0, 416.0, 13.5]\nexit_velocity = [0.0, 0.0, 0.0]\n\
                 contents = [\"standard_steel\"]\n\n[[mechs]]\nid = \"sling_left\"\n",
            ),
        ],
    )
}

/// The grey box with `walls[10]`, which holds up a ball in [`POCKET`], as a
/// gate, and a kickback at the right wall. With `open`, the rules open it.
fn gate_bundle(open: bool) -> ScratchDir {
    let mut edits = vec![
        (
            "table.toml",
            "[[lamps]]\nid = \"backglass_logo\"\n",
            "[[coils]]\nid = \"test_gate_coil\"\nnumber = 20\nkind = \"kicker\"\n\n\
             [[coils]]\nid = \"test_kick_coil\"\nnumber = 21\nkind = \"kicker\"\n\n\
             [[lamps]]\nid = \"backglass_logo\"\n",
        ),
        (
            "table.toml",
            "[[shots]]\nid = \"orbit\"\n",
            "[[mechs]]\nid = \"walls[10]\"\nkind = \"gate\"\ncoil = \"test_gate_coil\"\n\
             position = [457.5, 412.5, 0.0]\n\n\
             [[mechs]]\nid = \"test_kick\"\nkind = \"kickback\"\ncoil = \"test_kick_coil\"\n\
             position = [30.0, 480.0, 0.0]\nangle_deg = 90.0\n\n\
             [[shots]]\nid = \"orbit\"\n",
        ),
    ];
    if open {
        edits.push((
            "rules.lua",
            "function on_tick()\n  bind_ids()\n",
            "function on_tick()\n  bind_ids()\n  \
             if ticks == 6000 then pinball.pulse_coil(pinball.coil.test_gate_coil, 1000) end\n",
        ));
    }
    variant("kp270_gate", &edits)
}

fn load_dir(dir: &Path) -> Simulation {
    Simulation::load(dir, SimConfig::default()).unwrap_or_else(|e| panic!("{e}"))
}

/// A ball centre on the playfield, m.
fn mm(p: [f32; 2]) -> [f32; 3] {
    [p[0] * 1.0e-3, p[1] * 1.0e-3, 0.0135]
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    libm::sqrtf((0..3).map(|i| (a[i] - b[i]) * (a[i] - b[i])).sum())
}

fn speed(b: &BallState) -> f32 {
    distance(b.velocity_m_s, [0.0; 3])
}

fn pos(s: &Simulation, h: BallHandle) -> [f32; 3] {
    s.ball(h).expect("the ball is on the table").position_m
}

fn spawn(s: &mut Simulation, profile: &str, p: [f32; 3]) -> BallHandle {
    s.spawn_ball(profile, p, [0.0; 3]).expect("spawn")
}

/// Puts ball `h` to rest at `p` on `layer`.
fn pin_on(s: &mut Simulation, h: BallHandle, layer: u8, p: [f32; 3]) {
    let b = BallState {
        position_m: p,
        velocity_m_s: [0.0; 3],
        angular_velocity_rad_s: [0.0; 3],
        layer,
        ..s.ball(h).expect("the pinned ball is on the table")
    };
    assert!(s.set_ball_state(h, &b));
}

fn pin(s: &mut Simulation, h: BallHandle, p: [f32; 3]) {
    pin_on(s, h, 0, p);
}

/// The search's counters: (pulses, freed, returned).
fn acted(s: &Simulation) -> (u32, u32, u32) {
    let c = s.counters();
    (c.ball_search_pulses, c.balls_freed, c.balls_returned)
}

/// Whether the ball is at the shooter-lane exit or below it.
fn in_lane(p: [f32; 3]) -> bool {
    (p[0] - 0.492).abs() <= 0.0135 && p[1] < 0.190
}

fn no_faults(s: &Simulation) {
    assert!(!s.script_faulted(), "{:?}", s.script_error());
    let c = s.counters();
    assert_eq!(c.balls_escaped, 0, "{c:?}");
    assert_eq!(c.spawns_failed, 0, "{c:?}");
    for h in s.ball_handles() {
        let b = s.ball(h).expect("listed ball");
        assert!(
            b.position_m
                .iter()
                .chain(&b.velocity_m_s)
                .chain(&b.angular_velocity_rad_s)
                .chain(&b.orientation)
                .all(|v| v.is_finite()),
            "{b:?}"
        );
    }
}

/// Runs [`HOLD_TICKS`] ticks (pinning `pinned` before each) in which the
/// search must do nothing.
fn assert_left_alone(s: &mut Simulation, pinned: Option<(BallHandle, [f32; 3])>, what: &str) {
    for t in 1..=HOLD_TICKS {
        if let Some((h, p)) = pinned {
            pin(s, h, p);
        }
        s.advance(1);
        assert_eq!(acted(s), (0, 0, 0), "{what}: the search acted at tick {t}");
    }
    no_faults(s);
}

/// The control of an exclusion test: pins `h` at `p` until it is returned,
/// which must happen by [`RETURN_TICKS`] + [`SLACK`].
fn assert_returned(s: &mut Simulation, h: BallHandle, p: [f32; 3], what: &str) -> u64 {
    for t in 1..=RETURN_TICKS + SLACK {
        pin(s, h, p);
        s.advance(1);
        if s.counters().balls_returned > 0 {
            assert!(in_lane(pos(s, h)), "{what}: returned to {:?}", pos(s, h));
            no_faults(s);
            return t;
        }
    }
    panic!(
        "{what}: not returned within {RETURN_TICKS} ticks: {:?}",
        s.counters()
    );
}

// ---------------------------------------------------------------- 7

/// Requirement 2, a ball cradled on a raised flipper: it is held for 40 s
/// without the search acting. The control rests at the same point with the
/// flipper down and is returned.
#[test]
fn a_cradled_ball_is_left_alone() {
    on_sim_thread(|| {
        for profile in [STEEL, GLO, CERAMIC] {
            let mut s = load();
            s.set_switch("left_flipper", true).unwrap();
            s.advance(100);
            let h = spawn(&mut s, profile, mm([185.0, 190.0]));
            s.advance(3_000);
            let p = pos(&s, h);
            assert!(
                speed(&s.ball(h).unwrap()) < 0.01,
                "{profile}: the cradle came to rest"
            );
            assert_left_alone(&mut s, None, profile);
            assert!(distance(pos(&s, h), p) < 0.002, "{profile}: untouched");
            // The coil goes off, the rest goes on: the same place counts.
            s.set_switch("left_flipper", false).unwrap();
            s.advance(1);
            let t = assert_returned(&mut s, h, p, profile);
            eprintln!("cradle {profile}: returned {t} ticks after the release");
            assert!(t + 1 + SLACK >= RETURN_TICKS);
        }
    });
}

/// Requirement 2, balls waiting in the shooter lane (one on the plunger, and
/// a second on top of it). The control is the same rest outside the lane.
#[test]
fn balls_waiting_in_the_shooter_lane_are_left_alone() {
    on_sim_thread(|| {
        let mut s = load();
        let a = spawn(&mut s, STEEL, mm([492.0, 160.0]));
        s.advance(1_500);
        let b = spawn(&mut s, CERAMIC, mm([492.0, 160.0]));
        s.advance(1_500);
        assert!(in_lane(pos(&s, a)) && in_lane(pos(&s, b)));
        let p = pos(&s, a);
        assert_left_alone(&mut s, None, "shooter lane");
        assert!(distance(pos(&s, a), p) < 0.002);

        let mut s = load();
        let p = mm([410.0, 64.0]);
        let h = spawn(&mut s, STEEL, p);
        assert_returned(&mut s, h, p, "beside the lane");
    });
}

/// Requirement 2, a ball held in a lock, scoop or saucer (the VUK). The
/// control rests just outside its capture zone.
#[test]
fn a_ball_held_in_the_vuk_is_left_alone() {
    on_sim_thread(|| {
        let mut s = load();
        let h = spawn(&mut s, STEEL, mm([110.0, 800.0]));
        s.advance(10);
        assert_eq!(s.switch_closed("vuk_sw"), Some(true), "captured");
        assert_left_alone(&mut s, None, "VUK");
        assert_eq!(s.switch_closed("vuk_sw"), Some(true), "still held");
        assert!(distance(pos(&s, h), mm([110.0, 800.0])) < 0.03);

        let mut s = load();
        let p = mm([110.0, 750.0]);
        let h = spawn(&mut s, STEEL, p);
        assert_returned(&mut s, h, p, "outside the VUK");
        assert_eq!(s.switch_hits("vuk_sw"), Some(0));
    });
}

/// Requirement 2, a ball in range of a powered magnet. The control is the
/// same rest at the same place with the magnet off.
#[test]
fn a_ball_in_range_of_a_powered_magnet_is_left_alone() {
    on_sim_thread(|| {
        let p = mm([257.0, 530.0]);
        let on = magnet_bundle();
        let mut s = load_dir(&on);
        let h = spawn(&mut s, STEEL, p);
        assert_left_alone(&mut s, Some((h, p)), "powered magnet");

        let mut s = load();
        let h = spawn(&mut s, STEEL, p);
        assert_returned(&mut s, h, p, "unpowered magnet");
        // Out of range of the powered magnet the rest counts.
        let mut s = load_dir(&on);
        let p = mm(OPEN[0]);
        let h = spawn(&mut s, STEEL, p);
        assert_returned(&mut s, h, p, "out of the magnet's range");
    });
}

/// Requirement 2, a paused game: a paused simulation is not stepped. A run
/// with gaps (in which the host only reads) gives the state of the unsplit
/// run, and the gaps add no rest.
#[test]
fn a_pause_adds_no_rest() {
    on_sim_thread(|| {
        let start = || {
            let mut s = load();
            spawn(&mut s, STEEL, mm(POCKET));
            s
        };
        let total = RETURN_TICKS + 2_000;
        let mut whole = start();
        let mut returned_at = None;
        for t in 1..=total {
            whole.advance(1);
            if returned_at.is_none() && whole.counters().balls_returned > 0 {
                returned_at = Some(t);
            }
        }
        let returned_at = returned_at.expect("the control rest is acted on");
        for cuts in [
            vec![REST_TICKS - 1, returned_at - 1],
            vec![1, 5_000, REST_TICKS + 10, returned_at],
        ] {
            let mut split = start();
            for cut in cuts {
                split.advance(cut - split.tick());
                let before = (split.state_hash(), split.counters(), split.tick());
                for _ in 0..HOLD_TICKS {
                    std::hint::black_box((split.ball_handles(), split.snapshot().tick));
                }
                let after = (split.state_hash(), split.counters(), split.tick());
                assert_eq!(before, after, "nothing happens while paused");
                assert_eq!(
                    split.counters().balls_returned,
                    u32::from(cut >= returned_at),
                    "gap at {cut}"
                );
            }
            split.advance(total - split.tick());
            assert_eq!(split.state_hash(), whole.state_hash());
            assert_eq!(split.counters(), whole.counters());
        }
    });
}

// ---------------------------------------------------------------- 8

/// Requirement 1: nothing happens before `REST_TICKS`, the mechanisms are
/// tried from then on, and the ball is returned at `RETURN_TICKS`. It keeps
/// its handle and profile, and no ball is served or drained.
#[test]
fn the_search_starts_and_returns_on_time() {
    assert_eq!(
        (REST_TICKS, PULSE_INTERVAL_TICKS, RETURN_TICKS),
        (12_000, 250, 15_000)
    );
    assert_eq!(RETURN_SPACING_TICKS, 2_000);
    on_sim_thread(|| {
        for profile in [STEEL, GLO, CERAMIC] {
            for spot in OPEN {
                let mut s = load();
                let h = spawn(&mut s, profile, mm(spot));
                let id = s.ball(h).unwrap().profile;
                let (mut first_pulse, mut returned) = (None, None);
                for t in 1..=RETURN_TICKS + SLACK {
                    pin(&mut s, h, mm(spot));
                    s.advance(1);
                    let (pulses, _, back) = acted(&s);
                    if t < REST_TICKS {
                        assert_eq!(acted(&s), (0, 0, 0), "{profile} {spot:?}: tick {t}");
                    }
                    if pulses > 0 && first_pulse.is_none() {
                        first_pulse = Some(t);
                    }
                    if back > 0 {
                        returned = Some(t);
                        break;
                    }
                }
                eprintln!("{profile} {spot:?}: first pulse {first_pulse:?}, returned {returned:?}");
                let first = first_pulse.expect("the coils are tried before the return");
                assert!(
                    first <= REST_TICKS + PULSE_INTERVAL_TICKS + SLACK,
                    "{first}"
                );
                let back = returned.expect("the ball is returned");
                assert!(back.abs_diff(RETURN_TICKS) <= SLACK, "{back}");
                let b = s.ball(h).expect("the ball keeps its handle");
                assert_eq!(b.profile, id, "and its profile");
                assert!(in_lane(b.position_m), "{b:?}");
                s.advance(3_000);
                assert!(in_lane(pos(&s, h)), "it waits for the player");
                assert_eq!(s.balls_in_play(), 1);
                assert_eq!(s.counters().balls_drained, 0);
                assert_eq!(s.counters().balls_returned, 1);
                no_faults(&s);
            }
        }
    });
}

/// Requirement 2: holding the flipper again restarts the clock. Two rests of
/// 11 s with a short hold between them are not one rest of 22 s.
#[test]
fn holding_a_cradle_again_restarts_the_clock() {
    on_sim_thread(|| {
        let mut s = load();
        // Within the bat's reach, clear of it at rest and raised.
        let p = mm([164.0, 190.0]);
        let h = spawn(&mut s, STEEL, p);
        let run = |s: &mut Simulation, held: bool, ticks: u64| {
            s.set_switch("left_flipper", held).unwrap();
            for _ in 0..ticks {
                pin(s, h, p);
                s.advance(1);
                assert_eq!(acted(s), (0, 0, 0), "tick {}", s.tick());
            }
        };
        run(&mut s, true, 5_000);
        run(&mut s, false, 11_000);
        run(&mut s, true, 100);
        run(&mut s, false, 11_000);
        run(&mut s, true, 100);
        s.set_switch("left_flipper", false).unwrap();
        let t = assert_returned(&mut s, h, p, "after the last release");
        assert!(t.abs_diff(RETURN_TICKS) <= SLACK, "{t}");
    });
}

// ---------------------------------------------------------------- 9

/// Requirement 1 with several resting balls: they are returned one at a
/// time, at least `RETURN_SPACING_TICKS` apart, and never overlap.
#[test]
fn several_resting_balls_are_returned_one_at_a_time() {
    on_sim_thread(|| {
        for n in 2..=OPEN.len() {
            let mut s = load();
            let balls: Vec<_> = OPEN[..n]
                .iter()
                .enumerate()
                .map(|(i, &p)| (spawn(&mut s, [STEEL, CERAMIC, GLO][i], mm(p)), mm(p)))
                .collect();
            let mut back: Vec<Option<u64>> = vec![None; n];
            let limit = RETURN_TICKS + SLACK + (n as u64 - 1) * NEXT_RETURN_LIMIT;
            for t in 1..=limit {
                for (i, &(h, p)) in balls.iter().enumerate() {
                    if back[i].is_none() {
                        pin(&mut s, h, p);
                    }
                }
                let before = s.counters().balls_returned;
                s.advance(1);
                let mut moved = 0;
                for (i, &(h, _)) in balls.iter().enumerate() {
                    if back[i].is_none() && in_lane(pos(&s, h)) {
                        back[i] = Some(t);
                        moved += 1;
                    }
                }
                assert_eq!(s.counters().balls_returned - before, moved, "tick {t}");
                assert!(moved <= 1, "tick {t}: two returns at once");
                for i in 0..n {
                    for j in 0..i {
                        let d = distance(pos(&s, balls[i].0), pos(&s, balls[j].0));
                        assert!(d > 0.026, "tick {t}: balls {i} and {j} are {d} m apart");
                    }
                }
            }
            let mut ticks: Vec<u64> = back
                .iter()
                .map(|t| t.unwrap_or_else(|| panic!("not every ball came back: {back:?}")))
                .collect();
            ticks.sort_unstable();
            eprintln!("{n} balls: returned at {ticks:?}");
            assert!(ticks[0].abs_diff(RETURN_TICKS) <= SLACK, "{ticks:?}");
            for w in ticks.windows(2) {
                assert!(w[1] - w[0] >= RETURN_SPACING_TICKS, "{ticks:?}");
            }
            assert_eq!(s.balls_in_play(), n);
            no_faults(&s);
        }
    });
}

/// Requirement 1: a ball is not returned onto one that stands in the exit;
/// it follows when the exit is clear.
#[test]
fn a_return_waits_for_a_clear_exit() {
    on_sim_thread(|| {
        let mut s = load();
        let exit = mm([492.0, 160.0]);
        let blocker = spawn(&mut s, STEEL, exit);
        let h = spawn(&mut s, CERAMIC, mm(OPEN[0]));
        for t in 1..=RETURN_TICKS + 10_000 {
            pin(&mut s, blocker, exit);
            pin(&mut s, h, mm(OPEN[0]));
            s.advance(1);
            assert_eq!(s.counters().balls_returned, 0, "tick {t}: exit blocked");
        }
        assert!(s.remove_ball(blocker));
        let mut back = None;
        for t in 1..=NEXT_RETURN_LIMIT {
            pin(&mut s, h, mm(OPEN[0]));
            s.advance(1);
            if s.counters().balls_returned > 0 {
                back = Some(t);
                break;
            }
        }
        eprintln!("exit cleared: returned after {back:?} ticks");
        assert!(back.is_some(), "returned once the exit is clear");
        assert!(in_lane(pos(&s, h)));
        no_faults(&s);
    });
}

// ---------------------------------------------------------------- 10

/// Knocks `drop_1` down with a ball and takes that ball away again.
fn knock_drop_target(s: &mut Simulation) {
    let h = s
        .spawn_ball(STEEL, mm([213.0, 434.0]), [-0.68, 1.88, 0.0])
        .expect("spawn");
    s.advance(100);
    assert!(s.remove_ball(h));
    assert!(s.switch_hits("drop_1_sw").unwrap() > 0, "drop_1 was hit");
}

/// Requirement 1, first step: only bumper, sling and kickback coils are
/// pulsed. The dropped target stays down, the VUK, plunger and flippers do
/// not fire, and the gate that holds the ball up stays shut.
#[test]
fn pulses_fire_only_bumper_sling_and_kickback_coils() {
    on_sim_thread(|| {
        let dir = gate_bundle(false);
        let text = std::fs::read_to_string(dir.join("table.toml")).unwrap();
        let manifest = TableManifest::from_toml_str(&text).unwrap();
        let mut s = load_dir(&dir);
        let coils: Vec<_> = manifest
            .coils
            .iter()
            .map(|c| {
                let may = matches!(c.kind, CoilKind::Bumper | CoilKind::Sling)
                    || c.id == "test_kick_coil";
                (c.id.clone(), s.ids().coil(&c.id).expect("coil"), may)
            })
            .collect();
        let flippers: Vec<_> = ["lower_left", "lower_right", "upper_left"]
            .iter()
            .map(|n| (*n, s.flipper(n).expect("flipper").0))
            .collect();
        knock_drop_target(&mut s);
        let drop = (0..s.mech_set().len())
            .find(|&i| s.mech_set().drop_target_down(i).is_some())
            .expect("a drop target");
        assert_eq!(s.mech_set().drop_target_down(drop), Some(true));

        let h = spawn(&mut s, STEEL, mm(POCKET));
        let mut fired: Vec<(String, u64, u64)> = Vec::new();
        let mut on = vec![0u64; coils.len()];
        let mut settled = None;
        let mut t = 0;
        while s.counters().balls_returned == 0 {
            t += 1;
            assert!(t <= RETURN_TICKS + 2_000, "never returned");
            s.advance(1);
            for (i, (name, id, may)) in coils.iter().enumerate() {
                if s.mech_set().coil_on(*id) {
                    assert!(may, "tick {t}: {name} is on");
                    if on[i] == 0 {
                        fired.push((name.clone(), t, 0));
                    }
                    on[i] += 1;
                } else if on[i] > 0 {
                    let last = fired.iter_mut().rev().find(|f| f.0 == *name).unwrap();
                    last.2 = on[i];
                    on[i] = 0;
                }
            }
            for (name, rest) in &flippers {
                let (angle, _) = s.flipper(name).unwrap();
                assert!((angle - rest).abs() < 0.01, "tick {t}: {name} moved");
            }
            assert_eq!(
                s.mech_set().drop_target_down(drop),
                Some(true),
                "tick {t}: the drop target rose"
            );
            if s.counters().balls_returned == 0 && t > 3_000 {
                let p = *settled.get_or_insert(pos(&s, h));
                assert!(distance(pos(&s, h), p) < 0.005, "tick {t}: the gate opened");
            }
        }
        eprintln!("coils fired (name, tick, ticks on): {fired:?}");
        for name in ["bumper_1_coil", "sling_left_coil", "test_kick_coil"] {
            assert!(
                fired.iter().any(|f| f.0 == name),
                "{name} was never tried in {fired:?}"
            );
        }
        let mut starts: Vec<u64> = fired.iter().map(|f| f.1).collect();
        starts.dedup();
        for w in starts.windows(2) {
            assert!(
                w[1] - w[0] + 1 >= PULSE_INTERVAL_TICKS,
                "pulses closer than {PULSE_INTERVAL_TICKS} ticks: {starts:?}"
            );
        }
        for (name, tick, length) in &fired {
            assert!(
                *length <= u64::from(PULSE_MS) + 1,
                "{name} at {tick}: on for {length} ticks"
            );
        }
        assert_eq!(s.score(0).unwrap_or(0), 0);
        no_faults(&s);
    });
}

/// Control of the gate check above: when that gate does open, the ball that
/// rests on it falls.
#[test]
fn the_gate_control_opens_and_drops_the_ball() {
    on_sim_thread(|| {
        let dir = gate_bundle(true);
        let mut s = load_dir(&dir);
        let h = spawn(&mut s, STEEL, mm(POCKET));
        s.advance(5_900);
        let p = pos(&s, h);
        s.advance(1_100);
        assert!(
            s.ball(h).is_none_or(|b| distance(b.position_m, p) > 0.05),
            "the ball did not fall from {p:?}"
        );
    });
}

/// Requirement 1, first step: a ball at rest on a bumper is freed by the
/// pulses and needs no return.
#[test]
fn a_pulse_frees_a_ball_that_rests_on_a_bumper() {
    on_sim_thread(|| {
        let mut s = load();
        let h = spawn(&mut s, STEEL, mm(ON_BUMPER));
        s.advance(REST_TICKS - 1);
        let p = pos(&s, h);
        assert!(speed(&s.ball(h).unwrap()) < 0.01, "at rest on the bumper");
        assert_eq!(acted(&s), (0, 0, 0));
        let mut left = None;
        while s.tick() < RETURN_TICKS - 1 {
            s.advance(1);
            if s.ball(h).is_none_or(|b| distance(b.position_m, p) > 0.054) {
                left = Some(s.tick());
                break;
            }
        }
        s.advance(500);
        eprintln!("left the bumper at {left:?}: {:?}", s.counters());
        assert!(left.is_some(), "the bumper did not kick the ball away");
        let (pulses, freed, returned) = acted(&s);
        assert!(pulses > 0);
        assert_eq!((freed, returned), (1, 0));
        no_faults(&s);
    });
}

// ---------------------------------------------------------------- 11

/// Requirement 3: two runs of one scene with pulses and returns agree at
/// every tick.
#[test]
fn two_runs_agree_at_every_tick() {
    on_sim_thread(|| {
        let scene = || {
            let mut s = load();
            spawn(&mut s, STEEL, mm(POCKET));
            spawn(&mut s, GLO, mm(ON_BUMPER));
            s
        };
        let (mut a, mut b) = (scene(), scene());
        for t in 1..=RETURN_TICKS + 8_000 {
            a.advance(1);
            b.advance(1);
            assert_eq!(a.state_hash(), b.state_hash(), "tick {t}");
            assert_eq!(a.counters(), b.counters(), "tick {t}");
        }
        let (pulses, _, returned) = acted(&a);
        assert!(pulses > 0 && returned > 0, "{:?}", a.counters());
    });
}

/// Requirement 3: a recorded game that contains a return replays to the same
/// state, through the file format.
#[test]
fn a_recorded_game_with_a_return_replays_identically() {
    on_sim_thread(|| {
        let dir = jam_bundle();
        let mut rec = Recorder::new(load_dir(&dir));
        let button = |t: u64, i: CabinetInput, down: bool| {
            InputEvent::button(tick_end_ns(0, t) - 500_000, i, down)
        };
        for t in 1..=40_000u64 {
            let events: Vec<InputEvent> = match t {
                10 => vec![button(t, CabinetInput::Start, true)],
                40 => vec![button(t, CabinetInput::Start, false)],
                18_000 => vec![button(t, CabinetInput::Launch, true)],
                18_030 => vec![button(t, CabinetInput::Launch, false)],
                _ if t > 18_100 && t % 700 == 0 => {
                    vec![button(t, CabinetInput::LeftFlipper, true)]
                }
                _ if t > 18_100 && t % 700 == 80 => {
                    vec![button(t, CabinetInput::LeftFlipper, false)]
                }
                _ => Vec::new(),
            };
            rec.step(&events);
        }
        let (sim, recording) = rec.finish();
        let (pulses, _, returned) = acted(&sim);
        assert!(pulses > 0 && returned > 0, "{:?}", sim.counters());
        assert!(sim.score(0).is_some_and(|x| x > 0), "the ball was launched");
        no_faults(&sim);
        let recording = Recording::from_bytes(&recording.to_bytes()).expect("round trip");
        for run in 0..3 {
            assert_eq!(
                replay(&dir, &recording).expect("replay"),
                sim.state_hash(),
                "replay {run}"
            );
        }
    });
}

// ---------------------------------------------------------------- 12

/// Requirement 3: no tick of a full search (rest, pulses, returns) allocates
/// on the simulation thread.
#[test]
fn a_full_search_allocates_nothing() {
    on_sim_thread(|| {
        assert!(is_installed());
        let mut s = load();
        let balls: Vec<_> = OPEN
            .iter()
            .map(|&p| (spawn(&mut s, STEEL, mm(p)), mm(p)))
            .collect();
        let mut out = FrameStateSnapshot::default();
        let mut exempt = 0;
        for _ in 0..RETURN_TICKS + 12_000 {
            for &(h, p) in &balls {
                if !in_lane(pos(&s, h)) {
                    pin(&mut s, h, p);
                }
            }
            let t = s.tick() + 1;
            let ((), n, e) = count_allocs_split(|| s.step_1ms(t, &[], &mut out));
            assert_eq!(n, 0, "tick {t}: {n} allocation(s) in step_1ms");
            exempt += e;
        }
        let (pulses, _, returned) = acted(&s);
        eprintln!("pulses {pulses}, returned {returned}, Lua-arena allocations {exempt}");
        assert!(pulses > 0);
        assert_eq!(returned, 3);
        no_faults(&s);
    });
}

// ---------------------------------------------------------------- 13

/// Runs a ball placed at `place` for `ticks` ticks under a monitor with the
/// default thresholds. Returns every finding, and the search's counters.
fn monitored(place: [f32; 2], search: bool, ticks: u64) -> (Vec<Finding>, (u32, u32, u32)) {
    let info = TableInfo::load(&greybox()).expect("table info");
    let mut s = load();
    s.set_ball_search(search);
    spawn(&mut s, STEEL, mm(place));
    let mut mon = GameMonitor::new(&info, &s, 0, SoakConfig::default().stuck_ticks);
    mon.observe(&s);
    for _ in 0..ticks {
        s.advance(1);
        mon.observe(&s);
    }
    (mon.findings().to_vec(), acted(&s))
}

/// Requirement 4: the monitor reports the same StuckBall (tick, subject,
/// detail) with the search on and off; with it on, one FreedBall follows for
/// the same subject, whether a pulse or a return freed the ball.
#[test]
fn the_detector_still_reports_every_resting_ball() {
    assert_eq!(SoakConfig::default().stuck_ticks, 10_000);
    assert_eq!(FindingKind::FreedBall.name(), "FreedBall");
    on_sim_thread(|| {
        for place in [POCKET, ON_BUMPER] {
            let (off, none) = monitored(place, false, RETURN_TICKS + 3_000);
            let (on, did) = monitored(place, true, RETURN_TICKS + 3_000);
            eprintln!("{place:?}: off {off:?}\n  on {on:?}\n  counters {did:?}");
            assert_eq!(none, (0, 0, 0), "a disabled search does nothing");
            assert_eq!(off.len(), 1, "{off:?}");
            assert_eq!(off[0].kind, FindingKind::StuckBall);
            // The monitor also observed tick 0, so 10,001 observations of
            // rest (more than 10,000) end at tick 10,000.
            assert_eq!(off[0].tick, 10_000);
            assert_eq!(on.len(), 2, "one StuckBall, one FreedBall: {on:?}");
            assert_eq!(on[0], off[0], "the StuckBall is unchanged");
            assert_eq!(on[1].kind, FindingKind::FreedBall);
            assert_eq!(on[1].subject, on[0].subject);
            assert!(on[1].tick > on[0].tick);
        }
    });
}

fn jam_soak(play_on_stuck: bool, games: u32) -> SoakConfig {
    SoakConfig {
        games,
        seed: 1,
        threads: 2,
        max_game_ticks: 60_000,
        check_tick_budget: false,
        measure_timing: false,
        play_on_stuck,
        ..SoakConfig::default()
    }
}

fn count(r: &SoakReport, kind: FindingKind) -> usize {
    r.findings.iter().filter(|f| f.kind == kind).count()
}

/// Requirement 4: a soak of a table that jams still fails, and without
/// `play_on_stuck` (the default) its games end as `Stuck` like today. With
/// it they go on, and a freed ball does not hide the fault.
#[test]
fn a_soak_of_a_table_that_jams_still_fails() {
    assert!(!SoakConfig::default().play_on_stuck);
    on_sim_thread(|| {
        let jam = jam_bundle();
        let trap = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/autoplay/trap");
        for (name, dir) in [("jam", jam.path()), ("trap", trap.as_path())] {
            let today = run_soak(dir, &jam_soak(false, 3)).expect("soak");
            assert!(!today.passed(), "{name}");
            for g in &today.game_list {
                assert_eq!(g.end, GameEnd::Stuck, "{name}: {g:?}");
                assert!(g.ticks < REST_TICKS + 1_000, "{name}: {g:?}");
            }
            if name == "trap" {
                // What main (74d87f43, before the search) gives.
                let ticks: Vec<u64> = today.game_list.iter().map(|g| g.ticks).collect();
                assert_eq!(ticks, [10_345, 10_360, 10_505]);
            }
            assert_eq!(count(&today, FindingKind::StuckBall), 3, "{name}");
            assert_eq!(count(&today, FindingKind::FreedBall), 0, "{name}");

            let on = run_soak(dir, &jam_soak(true, 3)).expect("soak");
            eprintln!(
                "{name}: play_on_stuck: {} stuck, {} freed, ends {:?}",
                count(&on, FindingKind::StuckBall),
                count(&on, FindingKind::FreedBall),
                on.game_list
                    .iter()
                    .map(|g| (g.end, g.ticks))
                    .collect::<Vec<_>>()
            );
            assert!(!on.passed(), "{name}: a freed jam must still fail the soak");
            assert!(count(&on, FindingKind::StuckBall) >= 3, "{name}");
            // The first jam of every game is the one reported today.
            for f in &today.findings {
                if f.kind == FindingKind::StuckBall {
                    assert!(on.findings.contains(f), "{name}: {f:?} is missing");
                }
            }
            for g in &on.game_list {
                assert_ne!(g.end, GameEnd::Stuck, "{name}: {g:?}");
                assert!(g.ticks > RETURN_TICKS, "{name}: {g:?}");
            }
        }
        // On the table with a shooter lane every game gets its ball back.
        let on = run_soak(&jam, &jam_soak(true, 3)).expect("soak");
        for g in 0..3 {
            assert!(
                on.findings
                    .iter()
                    .any(|f| f.kind == FindingKind::FreedBall && f.game == g),
                "game {g}: {:?}",
                on.findings
            );
        }
    });
}

/// Requirement 3: a recorded bot game that contains a freed ball replays to
/// the soak's state hash.
#[test]
fn a_recorded_bot_game_with_a_freed_ball_replays_identically() {
    on_sim_thread(|| {
        let jam = jam_bundle();
        let r = run_soak_recording(&jam, &jam_soak(true, 2), &[0, 1]).expect("soak");
        assert!(count(&r.report, FindingKind::FreedBall) > 0);
        for (g, rec) in &r.recordings {
            let sum = &r.report.game_list[*g as usize];
            let played = replay_game(&jam, rec).expect("replay");
            assert_eq!(played.state_hash, sum.state_hash, "game {g}");
            assert_eq!(played.score, sum.score, "game {g}");
        }
    });
}

// ---------------------------------------------------------------- 14

/// A random rest: layer 0 anywhere above the inlanes and outside the VUK's
/// capture zone, or layer 1 on the upper deck.
fn rest_place() -> impl Strategy<Value = (u8, [f32; 3])> {
    prop_oneof![
        5 => (30.0f32..455.0, 230.0f32..1020.0)
            .prop_filter("held by the VUK", |(x, y)| {
                (x - 110.0) * (x - 110.0) + (y - 800.0) * (y - 800.0) > 60.0 * 60.0
            })
            .prop_map(|(x, y)| (0, mm([x, y]))),
        1 => (320.0f32..440.0, 885.0f32..1020.0)
            .prop_map(|(x, y)| (1, [x * 1.0e-3, y * 1.0e-3, 0.0635])),
    ]
}

/// The shooter lane is 44 mm wide: the largest built-in ball (79 mm) does not
/// fit into it and has its own property.
const OVERSIZE: &str = "jumbo_xl_resin";

/// `p`, raised so that a ball of `profile` touches the surface under it.
fn standing(profile: &str, p: [f32; 3]) -> [f32; 3] {
    let d = pin_core::profiles::builtin_profile(profile)
        .expect("built-in profile")
        .diameter_m;
    [p[0], p[1], p[2] - 0.0135 + 0.5 * d]
}

/// One to three balls that fit the shooter lane (profile index, layer,
/// position), at least 60 mm apart.
fn rests() -> impl Strategy<Value = Vec<(usize, u8, [f32; 3])>> {
    let names = pin_core::profiles::BUILTIN_PROFILE_NAMES;
    let fits: Vec<usize> = (0..names.len()).filter(|&i| names[i] != OVERSIZE).collect();
    prop::collection::vec((prop::sample::select(fits), rest_place()), 1..=3)
        .prop_map(|v| v.into_iter().map(|(p, (l, x))| (p, l, x)).collect())
        .prop_filter("balls overlap", |v: &Vec<(usize, u8, [f32; 3])>| {
            (0..v.len()).all(|i| (0..i).all(|j| distance(v[i].2, v[j].2) > 0.060))
        })
}

fn check_rests(balls: &[(usize, u8, [f32; 3])]) -> Result<(), String> {
    let mut s = load();
    let mut placed = Vec::new();
    for &(profile, layer, p) in balls {
        let name = pin_core::profiles::BUILTIN_PROFILE_NAMES[profile];
        let p = standing(name, p);
        let h = s
            .spawn_ball_on_layer(name, layer, p, [0.0; 3])
            .map_err(|e| e.to_string())?;
        placed.push((h, layer, p, None::<u64>));
    }
    let limit = RETURN_TICKS + SLACK + (balls.len() as u64 - 1) * NEXT_RETURN_LIMIT;
    for t in 1..=limit {
        for &(h, layer, p, back) in &placed {
            if back.is_none() {
                pin_on(&mut s, h, layer, p);
            }
        }
        s.advance(1);
        for b in &mut placed {
            let Some(now) = s.ball(b.0) else {
                return Err(format!("tick {t}: a resting ball left the table: {b:?}"));
            };
            if b.3.is_none() && in_lane(now.position_m) {
                b.3 = Some(t);
            }
        }
        if t < REST_TICKS && acted(&s) != (0, 0, 0) {
            return Err(format!("tick {t}: too early: {:?}", s.counters()));
        }
        if placed.iter().all(|b| b.3.is_some()) {
            break;
        }
    }
    let first = placed.iter().filter_map(|b| b.3).min();
    if first.is_none_or(|t| t > RETURN_TICKS + SLACK) || placed.iter().any(|b| b.3.is_none()) {
        return Err(format!("not returned in time: {placed:?}"));
    }
    s.advance(500);
    no_faults(&s);
    if s.balls_in_play() != balls.len() {
        return Err(format!("{} balls left", s.balls_in_play()));
    }
    if s.counters().balls_returned as usize != balls.len() {
        return Err(format!("returns: {:?}", s.counters()));
    }
    Ok(())
}

/// A resting ball that is wider than the lane at `p`: the tick of its return
/// (`None`: never by [`RETURN_TICKS`] + [`SLACK`]), or `Err` when the walls
/// push it further than one ball diameter in a tick, which is no rest.
fn oversize_return(p: [f32; 3]) -> Result<Option<u64>, ()> {
    let mut s = load();
    let p = standing(OVERSIZE, p);
    let h = spawn(&mut s, OVERSIZE, p);
    for t in 1..=RETURN_TICKS + SLACK {
        pin(&mut s, h, p);
        s.advance(1);
        if s.counters().balls_returned > 0 {
            s.advance(3_000);
            no_faults(&s);
            assert_eq!(s.balls_in_play(), 1);
            return Ok(Some(t));
        }
        if distance(pos(&s, h), p) > 0.027 {
            return Err(());
        }
    }
    Ok(None)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        rng_seed: prop::test_runner::RngSeed::Fixed(0x4B50_3237),
        ..ProptestConfig::default()
    })]

    /// Requirement 1 for random resting places, profiles and one to three
    /// balls: every ball is back in the shooter lane in time; none escapes
    /// and no state becomes non-finite.
    #[test]
    fn every_random_rest_ends_in_the_shooter_lane(balls in rests()) {
        let r = on_sim_thread({
            let balls = balls.clone();
            move || check_rests(&balls)
        });
        prop_assert!(r.is_ok(), "{balls:?}: {r:?}");
    }

    /// The same for a ball too large for the shooter lane: it is acted on in
    /// time, stays on the table and stays finite.
    #[test]
    fn an_oversize_ball_at_rest_is_acted_on_in_time(
        place in rest_place().prop_filter("layer 0", |r| r.0 == 0)
    ) {
        let r = on_sim_thread(move || oversize_return(place.1));
        prop_assume!(r.is_ok());
        let back = r.expect("a rest");
        prop_assert!(
            back.is_some_and(|t| t.abs_diff(RETURN_TICKS) <= SLACK),
            "{place:?}: {back:?}"
        );
    }
}
