//! #495, REQ-VIS-006. Probe the ceiling with the real solver. The replay
//! fixture's floor is on layer zero, leaving layers one and two free.
#[path = "sim_support/geometry.rs"]
mod geometry;
mod sim_support;

use pin_core::{sim::SimStep, snapshot::FrameStateSnapshot};
use sim_support::{ScratchDir, fixture_table_toml, fixture_variant, on_sim_thread};

const RECT: &str = "[[80,300],[420,300],[420,650],[80,650]]";

fn kit(outline: &str) -> ScratchDir {
    let layout = format!(
        r#"
schema_version = 1
[playfield]
width = 514
length = 1070
wall_height = 28
[[decks]]
window = true
layer = 2
z = -50
slope_y = -0.15
material = "wood"
outline = {outline}
"#
    );
    let mut table = fixture_table_toml();
    for (id, from, to, x, z) in [
        ("entry", 1, 2, 130, 30),
        ("underground", 1, 2, 200, -60),
        ("other", 1, 3, 270, 30),
        ("reverse", 2, 1, 340, 30),
    ] {
        table.push_str(&format!(
            r#"
[[layer_transitions]]
id = "{id}"
from_layer = {from}
to_layer = {to}
zone = {{min = [{x},420,{}], max = [{},480,{z}]}}
"#,
            z - 10,
            x + 20
        ));
    }
    fixture_variant(
        "window",
        &[
            ("layout.toml", Some(layout.as_bytes())),
            ("table.toml", Some(table.as_bytes())),
        ],
    )
}

#[test]
fn nonzero_layer_entry_clears_the_ball_even_at_the_zone_edge() {
    on_sim_thread(|| {
        let dir = kit(RECT);
        for profile in ["standard_steel", "jumbo_xl_resin"] {
            let mut sim = geometry::load(&dir).unwrap();
            // The public spawn API accepts built-ins beyond balls.profiles.
            let ball = sim
                .spawn_ball_on_layer(profile, 1, [0.1301, 0.45, 0.031], [0., 0., -2.])
                .unwrap();
            let mut out = FrameStateSnapshot::default();
            for t in 1..=36 {
                sim.step_1ms(t, &[], &mut out);
                assert_eq!(sim.ball(ball).unwrap().layer, 2);
            }
            let b = sim.ball(ball).unwrap();
            assert!(
                b.position_m[2] < -0.04 && b.velocity_m_s[2] < -2.,
                "{profile}: {b:?}"
            );
        }
    });
}

#[test]
fn other_transitions_leave_the_ceiling_solid() {
    on_sim_thread(|| {
        let dir = kit(RECT);
        for x in [0.21, 0.28, 0.35, 0.39] {
            let mut sim = geometry::load(&dir).unwrap();
            let ball = sim
                .spawn_ball_on_layer("standard_steel", 2, [x, 0.45, -0.031], [0., 0., 2.])
                .unwrap();
            let mut out = FrameStateSnapshot::default();
            for t in 1..=18 {
                sim.step_1ms(t, &[], &mut out);
            }
            let b = sim.ball(ball).unwrap();
            assert!(
                b.position_m[2] < -0.013 && b.velocity_m_s[2] < 0.,
                "{x}: {b:?}"
            );
        }
    });
}

#[test]
fn a_window_is_a_rectangle_not_an_arbitrary_bounding_box() {
    on_sim_thread(|| {
        for outline in [
            "[[80,300],[420,300],[400,650],[80,650]]",
            "[[80,300],[420,300],[420,650],[200,650],[200,500],[80,500]]",
            "[[80,300],[420,300],[80,300],[80,650]]",
            "[[80,300],[520,300],[520,650],[80,650]]",
        ] {
            let dir = kit(outline);
            let e = geometry::load(&dir).err().expect("invalid window accepted");
            assert!(e.to_string().contains("window"), "{e}");
        }
    });
}

#[test]
fn a_restricted_jumbo_does_not_enlarge_the_opening() {
    on_sim_thread(|| {
        let dir = kit(RECT);
        let path = dir.join("table.toml");
        let mut text = std::fs::read_to_string(&path).unwrap();
        // Only the XL profile can sweep x=177 mm from a zone ending at
        // 150 mm. It can use either layer only if both are allowed.
        text.push_str("\n[[balls.restrict]]\nprofile = \"jumbo_xl_resin\"\nlayers = [1]\n");
        std::fs::write(&path, text).unwrap();
        let mut sim = geometry::load(&dir).unwrap();
        let ball = sim
            .spawn_ball_on_layer("mini_steel", 2, [0.177, 0.45, -0.03], [0., 0., 2.])
            .unwrap();
        let mut out = FrameStateSnapshot::default();
        for t in 1..=17 {
            sim.step_1ms(t, &[], &mut out);
        }
        assert!(sim.ball(ball).unwrap().velocity_m_s[2] < 0.);
    });
}
