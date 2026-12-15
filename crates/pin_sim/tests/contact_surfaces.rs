//! SPEC §2.4. The same steel ball hitting a passive ring with different skins.
#![cfg(feature = "native-backends")]
mod sim_support;

use pin_sim::{SimConfig, Simulation};
use sim_support::{fixture_variant, on_sim_thread};

fn load(settings: &str) -> Result<Simulation, pin_sim::SimError> {
    let text = format!("schema_version = 1\n[[surfaces]]\nmech = \"bumper\"\n{settings}");
    let dir = fixture_variant("surface", &[("tuning.toml", Some(text.as_bytes()))]);
    Simulation::load(&dir, SimConfig::default())
}

#[test]
fn measured_rebound_uses_authored_pair_or_explicit_coefficient() {
    on_sim_thread(|| {
        for (surface, e) in [
            ("material = 'wood'", 0.25),
            ("material = 'rubber'", 0.65),
            ("material = 'plastic'\nrestitution = 0.9", 0.9),
            ("restitution = 0.0", 0.0),
            ("restitution = 1.0", 1.0),
        ] {
            let mut sim = load(surface).unwrap();
            // Start 1 mm off the 30 mm ring in free flight. The first
            // tick contains only the passive collision, before coil power.
            let h = sim
                .spawn_ball("standard_steel", [0.2125, 0.7, 0.016], [2.0, 0.0, 0.0])
                .unwrap();
            sim.advance(1);
            let v = sim.ball(h).unwrap().velocity_m_s[0];
            assert!((v + 2.0 * e).abs() < 0.001, "{surface}: {v}");
            assert!(v.abs() <= 2.00001);
            assert_eq!(sim.switch_hits("bumper_ring"), Some(1));
        }
    });
}

#[test]
fn invalid_or_ambiguous_surfaces_fail_load() {
    on_sim_thread(|| {
        for setting in [
            "",
            "material='clay'",
            "restitution=nan",
            "restitution=-0.01",
            "restitution=1.01",
            "restitution=0.5\n[[surfaces]]\nmech='bumper'\nmaterial='wood'",
            "material='steel'\n[[surfaces]]\nmech='unknown'\nmaterial='rubber'",
        ] {
            let err = load(setting).err().expect("invalid tuning");
            assert!(err.to_string().contains("tuning.toml"), "{err}");
        }
    });
}

#[test]
fn lowered_guide_allows_an_airborne_ball_to_pass() {
    on_sim_thread(|| {
        for (height, expected_sign) in [(5., 1.), (28., -1.)] {
            let mut table = sim_support::fixture_table_toml();
            table.push_str(&format!(
                "\n[[parts]]\nid='rail'\nkind='lane_guide'\nbind='lanes[0]'\noverrides.height={height:.1}\n"
            ));
            let dir = fixture_variant("rail", &[("table.toml", Some(table.as_bytes()))]);
            let mut sim = Simulation::load(&dir, SimConfig::default()).unwrap();
            // The left rail is at x=43 mm. The underside of the ball stays
            // above 8 mm, clear of the short guide throughout the shot.
            let h = sim
                .spawn_ball("standard_steel", [0.02, 0.8, 0.023], [2.0, 0., 0.])
                .unwrap();
            sim.advance(13);
            let v = sim.ball(h).unwrap().velocity_m_s[0];
            assert!(v * expected_sign > 0.1, "height {height} mm, vx={v}");
        }
    });
}

#[test]
fn unordered_pair_controls_oblique_rebound_and_spin() {
    on_sim_thread(|| {
        for (friction, expected_spin) in [(0.0, false), (0.6, true)] {
            let mut sim=load(&format!("material='rubber'\n[[material_pairs]]\nmaterials=['rubber','steel']\nrestitution=0.4\nfriction={friction:.1}")).unwrap();
            let h = sim
                .spawn_ball("standard_steel", [0.2125, 0.7, 0.016], [2.0, 0.0, 1.0])
                .unwrap();
            sim.advance(1);
            let b = sim.ball(h).unwrap();
            assert!((b.velocity_m_s[0] + 0.8).abs() < 0.001);
            let spin = b.angular_velocity_rad_s[1].abs();
            if expected_spin {
                // With enough friction a solid sphere sticks tangentially:
                // delta-v = 2/7 u, omega = 5/7 u/r. Allow one tick of gravity.
                assert!((spin * 0.0135 - 5.0 / 7.0).abs() < 0.012);
                assert!((b.velocity_m_s[2] - 5.0 / 7.0).abs() < 0.012);
            } else {
                assert!(spin < 0.001);
                assert!((b.velocity_m_s[2] - 1.0).abs() < 0.012);
            }
        }
    });
}

#[test]
fn rejects_duplicate_reversed_pair_and_invalid_coefficients() {
    on_sim_thread(|| {
        let pair =
            "\n[[material_pairs]]\nmaterials=['steel','rubber']\nfriction=0.2\nrestitution=0.7";
        for invalid in [
            pair.replace("0.2", "nan"),
            pair.replace("0.2", "-0.1"),
            pair.replace("0.7", "1.001"),
            pair.replace("steel", "wood"),
            format!(
                "{pair}{}",
                pair.replace("'steel','rubber'", "'rubber','steel'")
            ),
        ] {
            assert!(load(&format!("material='rubber'{invalid}")).is_err());
        }
    });
}
