//! KP-131 (issue #282), Independent Tester, black box: the `standup_target`
//! mech kind (SPEC §7.4 REQ-VIS-001, Appendix A.1 `[[mechs]]`).
//!
//! `kind = "standup_target"` parses to `MechKind::StandupTarget` and
//! serialises back to the same string; every previous kind string still parses
//! to its previous variant; an unknown kind is an error; the `[[mechs]]`
//! `deny_unknown_fields` rule still rejects an unknown key on a stand-up
//! entry.

use pin_core::schema::TableManifest;
use pin_core::schema::table::{MechDef, MechKind};
use std::path::Path;

const PREVIOUS: [(&str, MechKind); 10] = [
    ("bumper", MechKind::Bumper),
    ("sling", MechKind::Sling),
    ("drop_target", MechKind::DropTarget),
    ("spinner", MechKind::Spinner),
    ("vuk", MechKind::Vuk),
    ("plunger", MechKind::Plunger),
    ("kickback", MechKind::Kickback),
    ("diverter", MechKind::Diverter),
    ("newton_ball", MechKind::NewtonBall),
    ("gate", MechKind::Gate),
];

fn def_text(kind: &str, extra: &str) -> String {
    format!("id = \"m\"\nkind = \"{kind}\"\nposition = [100.0, 200.0, 0.0]\n{extra}")
}

fn parse(kind: &str, extra: &str) -> Result<MechDef, toml::de::Error> {
    toml::from_str::<MechDef>(&def_text(kind, extra))
}

/// REQ-VIS-001: `standup_target` parses to `MechKind::StandupTarget`, with
/// the stand-up's own keys.
#[test]
fn req_vis_001_standup_target_parses() {
    let d = parse(
        "standup_target",
        "switch = \"sw\"\nangle_deg = 30.0\nlayer = 1\nlength = 20.0\nheight = 30.0\nthickness = 4.0\n",
    )
    .expect("parses");
    assert_eq!(d.kind, MechKind::StandupTarget);
    assert_eq!(d.switch.as_deref(), Some("sw"));
    assert_eq!(d.angle_deg, Some(30.0));
    assert_eq!(d.layer, Some(1));
    assert_eq!(d.length, Some(20.0));
    assert_eq!(d.height, Some(30.0));
    assert_eq!(d.thickness, Some(4.0));
    // All defaults absent: still a valid entry.
    let d = parse("standup_target", "").expect("parses");
    assert_eq!(d.kind, MechKind::StandupTarget);
    assert!(d.length.is_none() && d.height.is_none() && d.thickness.is_none());
}

/// REQ-VIS-001: serialising a stand-up gives `kind = "standup_target"` and
/// the result parses back to an equal entry.
#[test]
fn req_vis_001_standup_target_round_trips() {
    let d = parse("standup_target", "switch = \"sw\"\nangle_deg = 200.0\n").unwrap();
    let text = toml::to_string(&d).unwrap();
    assert!(
        text.contains("kind = \"standup_target\""),
        "serialised: {text}"
    );
    let back: MechDef = toml::from_str(&text).unwrap();
    assert_eq!(back, d);
}

/// REQ-VIS-001: every previous kind string still parses to its variant and
/// serialises back to the same string; no previous kind became the new one.
#[test]
fn req_vis_001_previous_kinds_are_unchanged() {
    for (s, k) in PREVIOUS {
        let d = parse(s, "").unwrap_or_else(|e| panic!("{s}: {e}"));
        assert_eq!(d.kind, k, "{s}");
        assert_ne!(d.kind, MechKind::StandupTarget, "{s}");
        let text = toml::to_string(&d).unwrap();
        assert!(text.contains(&format!("kind = \"{s}\"")), "{s}: {text}");
    }
}

/// REQ-VIS-001: an unknown kind (and near misses of the new one) is an error.
#[test]
fn req_vis_001_unknown_kind_is_an_error() {
    for s in [
        "standup",
        "stand_up_target",
        "StandupTarget",
        "standup-target",
        "STANDUP_TARGET",
        "standup_target ",
        "target",
        "",
        "nonsense",
    ] {
        assert!(parse(s, "").is_err(), "kind `{s}` must be an error");
    }
}

/// REQ-VIS-001: an unknown key on a stand-up entry is still rejected.
#[test]
fn req_vis_001_unknown_key_on_a_standup_is_rejected() {
    assert!(parse("standup_target", "").is_ok());
    assert!(parse("standup_target", "bogus = 1\n").is_err());
    assert!(parse("standup_target", "width = 3.0\n").is_err());
    assert!(parse("standup_target", "drop_speed = 3.0\n").is_err());
}

/// REQ-VIS-001: through a whole table: the Tester's fixture table parses to a
/// stand-up between the other two mechs, serialises with
/// `kind = "standup_target"`, re-parses equal, and an unknown key added to
/// the stand-up's entry makes the table an error.
#[test]
fn req_vis_001_standup_in_a_whole_table() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../pin_tablegen/tests/fixtures/spec_kp131/table.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let t = TableManifest::from_toml_str(&text).expect("fixture parses");
    let kinds: Vec<MechKind> = t.mechs.iter().map(|m| m.kind).collect();
    assert_eq!(
        kinds,
        [MechKind::Bumper, MechKind::StandupTarget, MechKind::Sling]
    );
    let out = t.to_toml_string().unwrap();
    assert!(out.contains("kind = \"standup_target\""));
    assert_eq!(TableManifest::from_toml_str(&out).unwrap(), t);

    let bad = text.replace(
        "id = \"standup_1\"\n",
        "id = \"standup_1\"\nbogus_key = 1\n",
    );
    assert_ne!(bad, text, "fixture has the stand-up entry");
    assert!(TableManifest::from_toml_str(&bad).is_err());
}
