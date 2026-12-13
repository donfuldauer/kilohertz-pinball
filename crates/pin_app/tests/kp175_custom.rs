//! REQ-CAM-003, REQ-CAM-004. Exercise keyboard editing and saved values.
use pin_app::orchestrator::{CameraShare, CustomCameraParams};
use pin_app::ui::{AppConfig, AppSetting, CameraPreset, MenuInput, MenuState, Panel, SettingRow};

#[test]
fn each_custom_control_survives_save_and_handoff() {
    let before = AppConfig {
        camera_preset: CameraPreset::Custom,
        ..Default::default()
    };
    let mut menu = MenuState::new(before.clone());
    menu.apply(MenuInput::Toggle);
    menu.apply(MenuInput::ShowPanel(Panel::Display));
    for row in [
        SettingRow::CameraDistance,
        SettingRow::CameraHeight,
        SettingRow::CameraPitch,
        SettingRow::CameraFov,
        SettingRow::CameraLateral,
    ] {
        let pos = menu.display_rows().iter().position(|r| *r == row).unwrap();
        menu.apply(MenuInput::FocusRow(pos + 1));
        assert_eq!(menu.focused_setting(), Some(row));
        let old = menu.config().clone();
        menu.apply(MenuInput::Right);
        assert!(row.number(menu.config()) > row.number(&old));
        assert!(AppSetting::CameraPreset.differs(&old, menu.config()));
    }
    let saved = menu.config().to_toml_string().unwrap();
    let loaded = AppConfig::from_toml_str(&saved);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.config, *menu.config());
    let share = CameraShare::new();
    share.select_with_custom(
        loaded.config.camera_preset.to_view(),
        loaded.config.custom_camera(),
    );
    let (preset, custom) = share.take_with_custom().unwrap();
    assert_eq!(preset, CameraPreset::Custom.to_view());
    assert_eq!(custom, menu.config().custom_camera());
    assert!(share.take().is_none());
}

#[test]
fn cabinet_default_and_bad_values_are_local() {
    let multi = "display_mode='multi'\n";
    assert_eq!(
        AppConfig::from_toml_str(multi).config.camera_preset,
        CameraPreset::Cabinet
    );
    let chosen = AppConfig::from_toml_str(&format!("{multi}camera_preset='standard'"));
    assert_eq!(chosen.config.camera_preset, CameraPreset::Standard);
    let invalid = AppConfig::from_toml_str(
        "camera_height_m=nan\ncamera_fov_deg=300.0\ncamera_lateral_offset_m=-inf\ncamera_pitch_deg='bad'\ncamera_distance_m=1.25",
    );
    assert_eq!(invalid.warnings.len(), 4, "{:?}", invalid.warnings);
    assert_eq!(
        invalid.config.custom_camera(),
        CustomCameraParams {
            fov_deg: CustomCameraParams::MAX_FOV_DEG,
            distance_m: 1.25,
            ..Default::default()
        }
    );
}
