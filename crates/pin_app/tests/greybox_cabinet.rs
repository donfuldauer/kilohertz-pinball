//! #452 KP-193, REQ-CAB-006 / REQ-TBL-001: the grey-box test harness
//! uses the player's cabinet, including changes from the default preset.

mod support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use pin_core::schema::cabinet::{CabinetGeometry, CabinetManifest};
use std::{fs, path::Path};

fn app_geometry(dir: &Path) -> CabinetGeometry {
    let checked = validate_table(dir).expect("valid grey box");
    TableVisuals::of(&checked)
        .cabinet_geometry
        .expect("resolved cabinet")
}

#[test]
fn greybox_bundle_preserves_the_tables_cabinet() {
    let source = fs::read_to_string(support::greybox_src().join("cabinet.toml")).unwrap();
    let dir = support::greybox_bundle();
    assert_eq!(
        fs::read_to_string(dir.join("cabinet.toml")).unwrap(),
        source
    );
    let manifest = CabinetManifest::from_toml_str(&source).unwrap();
    assert_eq!(manifest.preset.as_deref(), Some("classic_standard"));
    assert_eq!(app_geometry(dir), manifest.resolve().unwrap());
}

#[test]
fn greybox_uses_the_default_only_when_the_cabinet_is_missing() {
    let src = support::scratch("private_greybox");
    fs::create_dir(src.join("display")).unwrap();
    for file in support::COPIED.into_iter().chain(["table.toml"]) {
        fs::copy(support::greybox_src().join(file), src.join(file)).unwrap();
    }
    let bare = support::scratch("no_cabinet");
    support::build_greybox_from(&src, &bare, "");
    assert!(!bare.join("cabinet.toml").exists());
    let default = CabinetGeometry::default_preset().unwrap();
    assert_eq!(app_geometry(&bare), default);

    let other = support::scratch("modern_cabinet");
    fs::write(
        src.join("cabinet.toml"),
        "schema_version = 1\npreset = \"modern_standard\"\n",
    )
    .unwrap();
    support::build_greybox_from(&src, &other, "");
    let modern = CabinetGeometry::preset("modern_standard").unwrap();
    assert_ne!(modern, default);
    assert_eq!(app_geometry(&other), modern);
}
