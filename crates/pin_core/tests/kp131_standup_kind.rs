//! #282 (KP-131), CR-017: `MechKind::StandupTarget` (TOML
//! `"standup_target"`), the collider owner of a stand-up target
//! (SPEC §7.4 REQ-VIS-001), and its `[[parts]]` bind.

use pin_core::TableManifest;
use pin_core::schema::SchemaError;
use pin_core::schema::table::{MechDef, MechKind};

const A1_TABLE: &str = include_str!("../fixtures/table.toml");

const STANDUP: &str = r#"
[[switches]]
id = "su_sw"
number = 90
kind = "target"

[[mechs]]
id = "su"
kind = "standup_target"
switch = "su_sw"
position = [100.0, 500.0, 0.0]
angle_deg = 270.0
length = 30.0
"#;

fn with(extra: &str) -> Result<TableManifest, SchemaError> {
    TableManifest::from_toml_str(&format!("{A1_TABLE}\n{extra}"))
}

/// Every kind and its TOML name, in declaration order (CR-017 appends
/// `standup_target` last, so no earlier variant moves).
const KINDS: [(MechKind, &str); 11] = [
    (MechKind::Bumper, "bumper"),
    (MechKind::Sling, "sling"),
    (MechKind::DropTarget, "drop_target"),
    (MechKind::Spinner, "spinner"),
    (MechKind::Vuk, "vuk"),
    (MechKind::Plunger, "plunger"),
    (MechKind::Kickback, "kickback"),
    (MechKind::Diverter, "diverter"),
    (MechKind::NewtonBall, "newton_ball"),
    (MechKind::Gate, "gate"),
    (MechKind::StandupTarget, "standup_target"),
];

/// REQ-VIS-001 (CR-017): `kind = "standup_target"` parses to
/// `MechKind::StandupTarget` and the table round-trips through TOML.
#[test]
fn req_vis_001_standup_target_parses_and_round_trips() {
    let t = with(STANDUP).unwrap_or_else(|e| panic!("{e}"));
    let m: &MechDef = t.mechs.iter().find(|m| m.id == "su").unwrap();
    assert_eq!(m.kind, MechKind::StandupTarget);
    assert_eq!(m.switch.as_deref(), Some("su_sw"));
    assert_eq!(m.length, Some(30.0));
    let text = t.to_toml_string().unwrap();
    assert!(text.contains("kind = \"standup_target\""), "{text}");
    assert_eq!(TableManifest::from_toml_str(&text).unwrap(), t);
}

/// REQ-VIS-001 (CR-017): every kind keeps its TOML name and its
/// discriminant order; an unknown kind is still an error.
#[test]
fn req_vis_001_every_kind_unchanged_and_unknown_refused() {
    for (i, (kind, name)) in KINDS.iter().enumerate() {
        let src =
            format!("[[mechs]]\nid = \"k{i}\"\nkind = \"{name}\"\nposition = [10.0, 20.0, 0.0]\n");
        let t = with(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(t.mechs.last().unwrap().kind, *kind, "{name}");
        assert_eq!(*kind as usize, i, "{name}: discriminant moved");
    }
    for bad in ["standup", "stand_up_target", "StandupTarget", "target", ""] {
        let src = format!("[[mechs]]\nid = \"x\"\nkind = \"{bad}\"\n");
        assert!(with(&src).is_err(), "`{bad}` accepted");
    }
}

/// REQ-VIS-001 (CR-017): a `[[parts]]` `standup_target` binds a
/// `standup_target` mech (`mechs:<id>` or `<id>`) and still binds a
/// `target` switch; it cannot bind another mech kind, and a stand-up mech
/// takes no other part kind.
#[test]
fn req_vis_001_standup_part_binds_the_mech() {
    for bind in ["mechs:su", "su"] {
        let t = with(&format!(
            "{STANDUP}\n[[parts]]\nid = \"face\"\nkind = \"standup_target\"\nbind = \"{bind}\"\nmaterial = \"plastic_black\"\n"
        ))
        .unwrap_or_else(|e| panic!("{bind}: {e}"));
        let lib = t.part_library().unwrap();
        let parts = t.resolve_parts(&lib).unwrap();
        let p = parts.iter().find(|p| p.name == "face").unwrap();
        assert_eq!(p.bind.as_deref(), Some(bind));
        assert_eq!(p.placement.position, [100.0, 500.0, 0.0]);
    }
    // The switch bind of #106 is unchanged.
    let t = with(&format!(
        "{STANDUP}\n[[parts]]\nid = \"face\"\nkind = \"standup_target\"\nbind = \"switches:su_sw\"\nposition = [5.0, 6.0, 0.0]\n"
    ));
    let t = t.unwrap_or_else(|e| panic!("{e}"));
    let lib = t.part_library().unwrap();
    let parts = t.resolve_parts(&lib).unwrap();
    let p = parts.iter().find(|p| p.name == "face").unwrap();
    assert_eq!(p.placement.position, [5.0, 6.0, 0.0]);
    let err = with(&format!(
        "{STANDUP}\n[[parts]]\nid = \"cap\"\nkind = \"pop_bumper\"\nbind = \"mechs:su\"\n"
    ))
    .unwrap_err();
    assert!(err.to_string().contains("cannot bind"), "{err}");
    let err =
        with("[[parts]]\nid = \"face\"\nkind = \"standup_target\"\nbind = \"mechs:bumper_1\"\n")
            .unwrap_err();
    assert!(err.to_string().contains("cannot bind"), "{err}");
}
