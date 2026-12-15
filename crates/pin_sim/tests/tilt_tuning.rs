//! SPEC §2.4 and REQ-CAB-008. Exercise the loaded pendulum, including
//! its actual tilt switch, under a real 60 ms digital nudge waveform.
#![cfg(feature = "native-backends")]

mod sim_support;
use pin_core::input::{CabinetAxis, InputEvent};
use pin_core::sim::{SimStep, TICK_NS};
use pin_sim::{SimConfig, Simulation};
use sim_support::{fixture_variant, on_sim_thread};

fn cabinet(settings: &str) -> Simulation {
    let tuning = format!("schema_version = 1\n[tilt_bob]\n{settings}");
    let dir = fixture_variant("bob", &[
        ("cabinet.toml", Some(b"schema_version = 1\npreset = \"classic_standard\"\n[legs.front_right.leveler]\nextension = 2.0\n[legs.rear_right.leveler]\nextension = 2.0\n")),
        ("tuning.toml", Some(tuning.as_bytes())),
    ]);
    Simulation::load(&dir, SimConfig::default()).unwrap()
}

fn tap(s: &mut Simulation) {
    for (value, duration) in [(0.04, 60), (0.0, 500)] {
        let tick = s.tick() + 1;
        s.step_1ms(
            tick,
            &[InputEvent::axis(tick * TICK_NS, CabinetAxis::NudgeX, value)],
            &mut Default::default(),
        );
        s.advance(duration - 1);
    }
}

#[test]
fn ring_clearance_changes_real_tilt_edges_and_recovers() {
    on_sim_thread(|| {
        // A 0.072 m/s impulse at 120 mm gives about 8 mm of free
        // excursion (v * sqrt(L/g)), between the two ring settings.
        for (settings, expected) in [("", 0), ("gap = 0.005", 1)] {
            let mut s = cabinet(settings);
            let bob = s.mech_set().tilt_bob();
            assert_eq!(bob.params().gravity, s.solver().config().gravity);
            assert!(bob.params().gravity.x < 0.0 && bob.params().gravity.y < 0.0);
            assert_eq!(bob.params().length, 0.12);
            assert_eq!(bob.params().damping, 0.5);
            assert_eq!(bob.params().restitution, 0.3);
            s.advance(1000);
            assert_eq!(s.switch_hits("tilt"), Some(0));
            tap(&mut s);
            assert_eq!(s.switch_hits("tilt"), Some(expected));
            assert_eq!(s.switch_closed("tilt"), Some(false));
            s.advance(2000);
            assert_eq!(s.switch_hits("tilt"), Some(expected));
        }
    });
}

#[test]
fn rod_length_changes_period_and_threshold() {
    on_sim_thread(|| {
        for (length, expected) in [(0.05, 0), (0.2, 1)] {
            let mut s = cabinet(&format!(
                "length = {length}\ngap = 0.007\ndamping = 0.1\nrestitution = 0.15"
            ));
            let bob = s.mech_set().tilt_bob();
            assert_eq!(bob.params().damping, 0.1);
            assert_eq!(bob.params().restitution, 0.15);
            assert!(
                (bob.small_swing_period() - core::f32::consts::TAU * libm::sqrtf(length / 9.81))
                    .abs()
                    < 1e-5
            );
            tap(&mut s);
            assert_eq!(s.switch_hits("tilt"), Some(expected));
        }
    });
}

#[test]
fn invalid_bob_parameters_fail_load_instead_of_silently_falling_back() {
    on_sim_thread(|| {
        for setting in [
            "gap = 0.0",
            "length = nan",
            "length = 0.03\ngap = 0.03",
            "length = 0.501",
            "gap = 0.051",
            "damping = -0.1",
            "damping = inf",
            "restitution = 1.01",
            "restitution = -0.01",
        ] {
            let tuning = format!("schema_version = 1\n[tilt_bob]\n{setting}");
            let dir = fixture_variant("bad_bob", &[("tuning.toml", Some(tuning.as_bytes()))]);
            let err = Simulation::load(&dir, SimConfig::default())
                .err()
                .expect("invalid bob");
            assert!(err.to_string().contains("tuning.toml"), "{setting}: {err}");
        }
    });
}

/// SPEC §2.4. Time two successive crossings in the same direction,
/// independently of the solver's reported small-swing period.
#[test]
fn loaded_rod_lengths_follow_the_pendulum_law() {
    on_sim_thread(|| {
        for length in [0.06_f32, 0.18] {
            let mut s = cabinet(&format!("length = {length}\ndamping = 0.0"));
            let mut crossings = Vec::new();
            let mut last_x = 0.0;
            for tick in 1..=1900 {
                let axis = if tick == 1 { 1.0 } else { 0.0 };
                s.step_1ms(
                    tick,
                    &[InputEvent::axis(tick * TICK_NS, CabinetAxis::NudgeX, axis)],
                    &mut Default::default(),
                );
                let x = s.mech_set().tilt_bob_offset().x;
                if last_x < 0.0 && x >= 0.0 {
                    crossings.push(tick);
                }
                last_x = x;
            }
            let expected = core::f32::consts::TAU * libm::sqrtf(length / 9.81);
            let measured = (crossings[1] - crossings[0]) as f32 * 0.001;
            assert!(
                (measured / expected - 1.0).abs() < 0.02,
                "{length} m: {measured} vs {expected}"
            );
            assert_eq!(s.switch_hits("tilt"), Some(0));
        }
    });
}

#[test]
fn sidecar_only_overrides_explicit_bob_settings() {
    on_sim_thread(|| {
        let mut table = std::fs::read_to_string(sim_support::fixture().join("table.toml")).unwrap();
        table.push_str("\n[physics]\ntilt_bob_length_mm=150.0\ntilt_bob_gap_mm=9.0\n");
        let dir = fixture_variant(
            "bob-precedence",
            &[
                ("table.toml", Some(table.as_bytes())),
                (
                    "tuning.toml",
                    Some(b"schema_version=1\n[tilt_bob]\ngap=0.007\n"),
                ),
            ],
        );
        let sim = Simulation::load(&dir, SimConfig::default()).unwrap();
        let params = sim.mech_set().tilt_bob().params();
        assert!((params.length - 0.15).abs() < 1e-7);
        assert!((params.gap - 0.007).abs() < 1e-7);
    });
}
