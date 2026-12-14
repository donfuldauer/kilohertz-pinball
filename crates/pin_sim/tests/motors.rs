//! REQ-TBL-005. Wire the Deep Current drive file into an independent
//! fixture so the test works without generated table assets.
mod sim_support;

use pin_sim::{SimConfig, Simulation};
use sim_support::*;

const SPEC: &str = include_str!("../../../tables/generations/deep_current/motors.toml");
const RULES: &str = r#"
function on_init()
  pinball.hold_coil(pinball.coil.disk_on, true)
  pinball.pulse_coil(pinball.coil.advance, 20)
end
function on_tick() end
"#;
fn table(motors: &str) -> ScratchDir {
    let mut table = fixture_table_toml();
    for (i, name) in ["disk_on", "advance"].iter().enumerate() {
        table += &format!(
            "\n[[coils]]\nid='{name}'\nnumber={}\nkind='diverter'\n",
            i + 4
        );
    }
    for i in 1..=4 {
        table += &format!(
            "\n[[switches]]\nid='face{i}'\nnumber={}\nkind='target'\n",
            i + 20
        );
    }
    fixture_variant(
        "drive",
        &[
            ("table.toml", Some(table.as_bytes())),
            ("rules.lua", Some(RULES.as_bytes())),
            ("motors.toml", Some(motors.as_bytes())),
        ],
    )
}

#[test]
fn lua_drives_published_poses_in_manifest_order() {
    on_sim_thread(|| {
        let bundle = table(SPEC);
        let trace = || {
            let mut sim = Simulation::load(&bundle, SimConfig::default()).unwrap();
            let mut trace = Vec::new();
            for dt in [1, 149, 150, 50] {
                sim.advance(dt);
                assert!(!sim.script_faulted(), "{:?}", sim.script_error());
                let parts = sim.snapshot().dynamic_meshes();
                assert_eq!(parts.len(), 3);
                assert!((parts[1].position_m[0] - 0.147).abs() < 1e-6);
                assert!((parts[2].position_m[0] - 0.346).abs() < 1e-6);
                trace.push(parts.to_vec());
            }
            trace
        };
        let poses = trace();
        assert_eq!(poses, trace());
        assert_ne!(poses[0][1], poses[1][1]);
        assert_ne!(poses[1][2], poses[2][2]);
        assert_eq!(poses[2][2], poses[3][2]);
        assert!(poses[2][2].orientation[2].abs() < 1e-5);
    });
}

#[test]
fn invalid_drives_fail_at_load() {
    on_sim_thread(|| {
        for bad in [
            SPEC.replace("disk_on", "missing"),
            SPEC.replace("face2", "center_rollover"),
            SPEC.replace("face3", "absent"),
            SPEC.replace("346.0", "147.0"),
            SPEC.replace("current", "bumper"),
            SPEC.to_owned() + &" ".repeat(65536),
        ] {
            let error = Simulation::load(&table(&bad), SimConfig::default())
                .err()
                .expect("invalid motors accepted");
            assert!(error.to_string().contains("motors.toml"), "{error}");
        }
    });
}

#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;

#[test]
fn motor_contacts_and_pose_publication_do_not_allocate() {
    use pin_core::sim::SimStep;
    use pin_sim::alloc_guard::{count_allocs_split, is_installed};
    assert!(is_installed());
    on_sim_thread(|| {
        let mut sim = Simulation::load(&table(SPEC), SimConfig::default()).unwrap();
        let mut frame = *sim.snapshot();
        for t in 1..=500 {
            if t == 301 {
                sim.spawn_ball("standard_steel", [0.346, 0.84, 0.0135], [0., 2., 0.])
                    .unwrap();
                sim.spawn_ball("standard_steel", [0.177, 0.905, 0.0138], [0.; 3])
                    .unwrap();
            }
            let ((), allocations, _) = count_allocs_split(|| sim.step_1ms(t, &[], &mut frame));
            assert_eq!(allocations, 0, "tick {t}");
        }
    });
}
