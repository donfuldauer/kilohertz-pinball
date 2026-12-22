//! A UI-free consumer. All engine types come through one public dependency.
use pin_engine::{LayoutManifest, TableManifest, cad, validate_table};
use std::path::Path;

fn bundle() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../pin_sim/tests/fixtures/replay_table"
    ))
}

#[test]
fn editor_can_generate_and_validate_without_rules_backends() {
    let layout = std::fs::read_to_string(bundle().join("layout.toml")).unwrap();
    let base = std::fs::read_to_string(bundle().join("table.toml")).unwrap();
    let generated = cad::generate(
        &LayoutManifest::from_toml_str(&layout).unwrap(),
        &TableManifest::from_toml_str(&base).unwrap(),
    )
    .unwrap();
    assert!(generated.glb.starts_with(b"glTF"));
    let checked = validate_table(bundle()).unwrap();
    assert_eq!(checked.table.manifest.meta.id, generated.table.meta.id);
}

#[cfg(any(feature = "native-backends", feature = "lua"))]
#[test]
fn game_can_run_the_checked_bundle() {
    use pin_engine::{FrameStateSnapshot, InputEvent, SimConfig, SimStep, core::CabinetInput};
    let checked = validate_table(bundle()).unwrap();
    #[cfg(feature = "native-backends")]
    let mut game = pin_engine::load_checked(&checked, SimConfig::default()).unwrap();
    #[cfg(not(feature = "native-backends"))]
    let mut engine =
        pin_engine::portable::Engine::from_vfs(checked.snapshot.vfs(), SimConfig::default())
            .unwrap();
    #[cfg(not(feature = "native-backends"))]
    let game = engine.sim_mut();

    assert_eq!(game.table_hash(), checked.snapshot.bundle_hash());
    let mut frame = FrameStateSnapshot::default();
    let press = InputEvent::button(0, CabinetInput::LeftFlipper, true);
    game.step_1ms(1, &[press], &mut frame);
    game.step_1ms(2, &[], &mut frame);
    assert_eq!(frame.tick, 2);
    assert_eq!(frame.ball_count, 1);
}
