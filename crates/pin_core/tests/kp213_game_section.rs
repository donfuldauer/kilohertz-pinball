//! KP-213 (#510, CR-029): the `table.toml` `[game]` section and `[[part_adjust]]`
//! placements. Each test's doc comment names the brief requirement (R1-R8) or rule (C.1-C.6,
//! D) it checks.

use pin_core::schema::parts::{MAX_PART_ADJUST, PartAdjustDef, PartKind, PlacementVariant};
use pin_core::schema::table::{
    DEFAULT_BALLS_PER_GAME, DEFAULT_EXTRA_BALL_VALUE, DEFAULT_GAME_MAX_PLAYERS, GameModeDef,
    GameSection, MAX_BALL_SAVE_DEFAULT_MS, MAX_BALLS_PER_GAME, MAX_EXTRA_BALL_VALUE,
    MAX_GAME_SWITCHES,
};
use pin_core::schema::{CabinetGeometry, SchemaError};
use pin_core::script::{Difficulty, GameMode, MAX_PLAYERS};
use pin_core::{LayoutManifest, TableManifest};
use proptest::prelude::*;

const TABLE_GAME: &str = include_str!("../fixtures/table_game.toml");
const LAYOUT_ADJUST: &str = include_str!("../fixtures/layout_adjust.toml");
const GLASS_MM: f32 = 80.0;

/// The fixture's `[game]` block.
const GAME_BLOCK: &str = r#"[game]
balls_per_game = 3
trough_switches = ["trough_1", "trough_2", "trough_3"]
shooter_switch = "shooter_lane"
outlane_switches = ["left_outlane", "right_outlane"]   # also trigger Super Slow-Motion
drain_switch = "drain"                                  # the drain zone between the flippers
serve_coil = "trough_eject"
launch = "auto_launch"         # omit: the player launches
max_players = 4
ball_save_default_ms = 8000
extra_ball_value = 250000
modes = ["standard", "practice", "arcade", "one_ball", "tournament"]
"#;

/// The fixture text up to its `[game]` block.
fn head() -> &'static str {
    TABLE_GAME.split_once("\n[game]\n").unwrap().0
}

/// The fixture text from its `[[parts]]` on.
fn tail() -> &'static str {
    let at = TABLE_GAME.find("# A stand-alone rubber ring").unwrap();
    &TABLE_GAME[at..]
}

/// The fixture with `game` in place of its `[game]` block and no parts or adjustments.
fn with_game(game: &str) -> String {
    format!("{}\n{game}\n", head())
}

/// The fixture's `[game]` block with `key = value` replaced (or added when absent).
fn game_with(key: &str, value: &str) -> String {
    let mut out = String::new();
    let mut done = false;
    for line in GAME_BLOCK.lines() {
        if line.split('=').next().map(str::trim) == Some(key) {
            out.push_str(&format!("{key} = {value}\n"));
            done = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !done {
        out.push_str(&format!("{key} = {value}\n"));
    }
    out
}

/// The fixture's `[game]` block without `key`.
fn game_without(key: &str) -> String {
    GAME_BLOCK
        .lines()
        .filter(|l| l.split('=').next().map(str::trim) != Some(key))
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The fixture with its `[[parts]]`, then `adjust` in place of its `[[part_adjust]]`s.
fn with_adjust(adjust: &str) -> String {
    let parts = tail().split_once("# The left outlane post").unwrap().0;
    format!("{}\n{GAME_BLOCK}\n{parts}{adjust}\n", head())
}

fn table() -> TableManifest {
    TableManifest::from_toml_str(TABLE_GAME).unwrap()
}

fn layout() -> LayoutManifest {
    LayoutManifest::from_toml_str(LAYOUT_ADJUST).unwrap()
}

fn cabinet() -> CabinetGeometry {
    CabinetGeometry::default_preset().unwrap()
}

/// The error text of a table that must not parse.
fn err(text: &str) -> String {
    match TableManifest::from_toml_str(text) {
        Ok(_) => panic!("parsed but should not:\n{text}"),
        Err(e) => e.to_string(),
    }
}

fn assert_err_has(text: &str, needles: &[&str]) {
    let e = err(text);
    for n in needles {
        assert!(e.contains(n), "error `{e}` lacks `{n}`");
    }
}

// ---------------------------------------------------------------------------
// [game] (R1, C.1-C.5).
// ---------------------------------------------------------------------------

/// R1 / deliverable 5: the fixture's valid `[game]` parses with every key, and the
/// constants match the brief.
#[test]
fn fixture_game_section_parses() {
    let t = table();
    let g = t.game.as_ref().unwrap();
    assert_eq!(g.balls_per_game, 3);
    assert_eq!(g.trough_switches, ["trough_1", "trough_2", "trough_3"]);
    assert_eq!(g.shooter_switch, "shooter_lane");
    assert_eq!(g.outlane_switches, ["left_outlane", "right_outlane"]);
    assert_eq!(g.drain_switch, "drain");
    assert_eq!(g.serve_coil, "trough_eject");
    assert_eq!(g.launch.as_deref(), Some("auto_launch"));
    assert_eq!(g.max_players, 4);
    assert_eq!(g.ball_save_default_ms, 8000);
    assert_eq!(g.extra_ball_value, 250_000);
    assert_eq!(
        g.supported_modes(),
        [
            GameMode::Standard,
            GameMode::Practice,
            GameMode::Arcade,
            GameMode::OneBall,
            GameMode::Tournament
        ]
    );
    assert!(g.supports(GameMode::Arcade));
    assert!(!g.supports(GameMode::Time));
    assert_eq!(t.part_adjust.len(), 3);
    assert_eq!(
        (
            DEFAULT_BALLS_PER_GAME,
            MAX_BALLS_PER_GAME,
            DEFAULT_GAME_MAX_PLAYERS,
            MAX_BALL_SAVE_DEFAULT_MS,
            MAX_EXTRA_BALL_VALUE,
            DEFAULT_EXTRA_BALL_VALUE,
            MAX_GAME_SWITCHES
        ),
        (3, 10, 4, 60_000, 1_000_000_000, 100_000, 8)
    );
    assert_eq!(DEFAULT_GAME_MAX_PLAYERS as usize, MAX_PLAYERS);
}

/// R1: a `[game]` with only the required keys gets every default (3 balls, 4 players, no
/// ball save, 100 000 per converted extra ball, no outlanes, player launch, every mode).
#[test]
fn minimal_game_section_gets_defaults() {
    let text = with_game(
        r#"[game]
trough_switches = ["trough_1"]
shooter_switch = "shooter_lane"
drain_switch = "drain"
serve_coil = "trough_eject"
"#,
    );
    let t = TableManifest::from_toml_str(&text).unwrap();
    let g = t.game.unwrap();
    assert_eq!(g.balls_per_game, DEFAULT_BALLS_PER_GAME);
    assert_eq!(g.max_players, DEFAULT_GAME_MAX_PLAYERS);
    assert_eq!(g.ball_save_default_ms, 0);
    assert_eq!(g.extra_ball_value, DEFAULT_EXTRA_BALL_VALUE);
    assert!(g.outlane_switches.is_empty());
    assert_eq!(g.launch, None);
    assert!(g.modes.is_empty());
    assert_eq!(g.supported_modes(), GameMode::ALL);
    assert!(GameMode::ALL.into_iter().all(|m| g.supports(m)));
}

/// R1: `[game]` and `[[part_adjust]]` round-trip through the writer.
#[test]
fn game_and_adjust_round_trip() {
    let t = table();
    let text = t.to_toml_string().unwrap();
    assert!(text.contains("[game]") && text.contains("[[part_adjust]]"));
    assert_eq!(TableManifest::from_toml_str(&text).unwrap(), t);
    let minimal = TableManifest::from_toml_str(&with_game(&game_without("modes"))).unwrap();
    let text = minimal.to_toml_string().unwrap();
    assert!(!text.contains("modes"));
    assert_eq!(TableManifest::from_toml_str(&text).unwrap(), minimal);
}

/// R1: each required key is required (a parse error naming it).
#[test]
fn required_game_keys() {
    for key in [
        "trough_switches",
        "shooter_switch",
        "drain_switch",
        "serve_coil",
    ] {
        assert_err_has(&with_game(&game_without(key)), &[key]);
    }
}

/// C.1: `game.balls_per_game` is 1..=10.
#[test]
fn balls_per_game_bounds() {
    for v in ["0", "11"] {
        assert_err_has(
            &with_game(&game_with("balls_per_game", v)),
            &["`game.balls_per_game`"],
        );
    }
    for v in ["1", "10"] {
        TableManifest::from_toml_str(&with_game(&game_with("balls_per_game", v))).unwrap();
    }
}

/// C.1: `game.max_players` is 1..=4.
#[test]
fn max_players_bounds() {
    for v in ["0", "5"] {
        assert_err_has(
            &with_game(&game_with("max_players", v)),
            &["`game.max_players`"],
        );
    }
    for v in ["1", "4"] {
        TableManifest::from_toml_str(&with_game(&game_with("max_players", v))).unwrap();
    }
}

/// C.1: `game.ball_save_default_ms` is at most 60 000.
#[test]
fn ball_save_bound() {
    assert_err_has(
        &with_game(&game_with("ball_save_default_ms", "60001")),
        &["`game.ball_save_default_ms`"],
    );
    TableManifest::from_toml_str(&with_game(&game_with("ball_save_default_ms", "60000"))).unwrap();
}

/// C.1: `game.extra_ball_value` is at most 1 000 000 000.
#[test]
fn extra_ball_value_bound() {
    assert_err_has(
        &with_game(&game_with("extra_ball_value", "1000000001")),
        &["`game.extra_ball_value`"],
    );
    TableManifest::from_toml_str(&with_game(&game_with("extra_ball_value", "1000000000"))).unwrap();
}

/// C.1: negative and wrong-type integers fail in serde; the text names the key.
#[test]
fn negative_and_wrong_type_integers() {
    for (key, v) in [
        ("balls_per_game", "-1"),
        ("max_players", "\"four\""),
        ("ball_save_default_ms", "1.5"),
        ("extra_ball_value", "-5"),
    ] {
        let e = TableManifest::from_toml_str(&with_game(&game_with(key, v))).unwrap_err();
        assert!(matches!(e, SchemaError::Parse(_)), "{e}");
        assert!(e.to_string().contains(key), "{e}");
    }
}

/// C.2: `game.trough_switches` has 1..=8 entries; `game.outlane_switches` at most 8.
#[test]
fn switch_list_lengths() {
    assert_err_has(
        &with_game(&game_with("trough_switches", "[]")),
        &["`game.trough_switches`"],
    );
    let nine = format!(
        "[{}]",
        (0..9)
            .map(|i| format!("\"t{i}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_err_has(
        &with_game(&game_with("trough_switches", &nine)),
        &["`game.trough_switches`", "9"],
    );
    assert_err_has(
        &with_game(&game_with("outlane_switches", &nine)),
        &["`game.outlane_switches`", "9"],
    );
}

/// C.3: every switch key names a `[[switches]]` id; the error carries the key and index.
#[test]
fn unknown_switch_in_each_key() {
    for (key, value, path) in [
        (
            "trough_switches",
            r#"["trough_1", "nope"]"#,
            "`game.trough_switches[1]`",
        ),
        ("shooter_switch", r#""nope""#, "`game.shooter_switch`"),
        (
            "outlane_switches",
            r#"["left_outlane", "right_outlane", "nope"]"#,
            "`game.outlane_switches[2]`",
        ),
        ("drain_switch", r#""nope""#, "`game.drain_switch`"),
    ] {
        let e = err(&with_game(&game_with(key, value)));
        assert!(e.contains(path), "{e}");
        assert!(e.contains("unknown switch `nope`"), "{e}");
    }
}

/// C.3: `serve_coil` and `launch` name `[[coils]]` ids.
#[test]
fn unknown_coils() {
    assert_err_has(
        &with_game(&game_with("serve_coil", "\"nope\"")),
        &["`game.serve_coil`", "unknown coil `nope`"],
    );
    assert_err_has(
        &with_game(&game_with("launch", "\"nope\"")),
        &["`game.launch`", "unknown coil `nope`"],
    );
    // A switch name is not a coil.
    assert_err_has(
        &with_game(&game_with("serve_coil", "\"drain\"")),
        &["`game.serve_coil`"],
    );
}

/// C.4: a switch repeated inside a list or across roles is rejected, naming both keys.
#[test]
fn repeated_switch_names() {
    assert_err_has(
        &with_game(&game_with(
            "trough_switches",
            r#"["trough_1", "trough_2", "trough_1"]"#,
        )),
        &["`game.trough_switches[2]`", "`game.trough_switches[0]`"],
    );
    assert_err_has(
        &with_game(&game_with("drain_switch", r#""trough_3""#)),
        &["`game.drain_switch`", "`game.trough_switches[2]`"],
    );
    assert_err_has(
        &with_game(&game_with("outlane_switches", r#"["shooter_lane"]"#)),
        &["`game.outlane_switches[0]`", "`game.shooter_switch`"],
    );
    assert_err_has(
        &with_game(&game_with("shooter_switch", r#""trough_2""#)),
        &["`game.shooter_switch`", "`game.trough_switches[1]`"],
    );
}

/// C.5: `game.modes` has no duplicate; an unknown mode name is a parse error.
#[test]
fn duplicate_and_unknown_modes() {
    assert_err_has(
        &with_game(&game_with("modes", r#"["arcade", "time", "arcade"]"#)),
        &["`game.modes[2]`", "arcade"],
    );
    let e =
        TableManifest::from_toml_str(&with_game(&game_with("modes", r#"["bogus"]"#))).unwrap_err();
    assert!(matches!(e, SchemaError::Parse(_)), "{e}");
    assert!(e.to_string().contains("modes") && e.to_string().contains("bogus"));
    let all = r#"["standard", "practice", "arcade", "one_ball", "time", "flips", "distance", "tournament"]"#;
    let t = TableManifest::from_toml_str(&with_game(&game_with("modes", all))).unwrap();
    assert_eq!(t.game.unwrap().supported_modes(), GameMode::ALL);
}

/// C (unknown keys): an unknown key inside `[game]` is rejected naming it.
#[test]
fn unknown_key_in_game() {
    let e = TableManifest::from_toml_str(&with_game(&game_with("bonus_x", "2"))).unwrap_err();
    assert!(matches!(e, SchemaError::Parse(_)), "{e}");
    assert!(e.to_string().contains("bonus_x"), "{e}");
}

/// C: the writer refuses a `[game]` the reader would refuse.
#[test]
fn writer_refuses_invalid_game() {
    let mut t = table();
    t.game.as_mut().unwrap().balls_per_game = 0;
    assert!(
        t.to_toml_string()
            .unwrap_err()
            .to_string()
            .contains("`game.balls_per_game`")
    );
    let mut t = table();
    t.game.as_mut().unwrap().modes = vec![GameModeDef::Time; 9];
    assert!(
        t.to_toml_string()
            .unwrap_err()
            .to_string()
            .contains("`game.modes`")
    );
}

/// R1 / API A: `GameModeDef` maps one to one onto `GameMode` and uses snake_case names.
#[test]
fn game_mode_def_mapping() {
    for m in GameMode::ALL {
        assert_eq!(GameModeDef::from(m).mode(), m);
    }
    let g: GameSection = toml::from_str(
        "trough_switches = [\"a\"]\nshooter_switch = \"b\"\ndrain_switch = \"c\"\n\
         serve_coil = \"d\"\nmodes = [\"one_ball\", \"tournament\"]\n",
    )
    .unwrap();
    assert_eq!(g.modes, [GameModeDef::OneBall, GameModeDef::Tournament]);
}

// ---------------------------------------------------------------------------
// [[part_adjust]] parse rules (R2, C.6).
// ---------------------------------------------------------------------------

/// C.6: an unknown `part` names `part_adjust[i].part`.
#[test]
fn adjust_unknown_part() {
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"ghost\"\n[part_adjust.easy]\nposition = [1.0, 1.0, 0.0]\n",
        ),
        &["`part_adjust[0].part`", "unknown part `ghost`"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"walls[0]\"\n[part_adjust.easy]\nposition = [1.0, 1.0, 0.0]\n",
        ),
        &["`part_adjust[0].part`", "posts[N]"],
    );
}

/// C.6: a part bound to a layout element is adjusted through that element.
#[test]
fn adjust_layout_bound_part_is_redirected() {
    let text = with_adjust(
        "[[parts]]\nid = \"lp\"\nkind = \"post\"\nbind = \"posts[0]\"\n\
         [[part_adjust]]\npart = \"lp\"\n[part_adjust.easy.overrides]\ndiameter = 11.0\n",
    );
    assert_err_has(&text, &["`part_adjust[0].part`", "posts[0]"]);
}

/// C.6: two entries for one part are rejected (`posts[00]` is `posts[0]`).
#[test]
fn adjust_duplicate_entries() {
    let one =
        "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy]\nposition = [56.0, 352.0, 0.0]\n";
    let two = "[[part_adjust]]\npart = \"posts[00]\"\n[part_adjust.hard]\nposition = [64.0, 346.0, 0.0]\n";
    assert_err_has(
        &with_adjust(&format!("{one}{two}")),
        &["`part_adjust[1].part`", "`part_adjust[0]`"],
    );
    let ring = "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.easy.overrides]\nring_size = \"ring_32\"\n";
    assert_err_has(
        &with_adjust(&format!("{ring}{ring}")),
        &["`part_adjust[1].part`", "upper_ring"],
    );
}

/// C.6: each entry has `easy` or `hard`; each variant and `overrides` sets a field.
#[test]
fn adjust_needs_content() {
    assert_err_has(
        &with_adjust("[[part_adjust]]\npart = \"posts[0]\"\n"),
        &["`part_adjust[0]`", "posts[0]", "`easy` or `hard`"],
    );
    assert_err_has(
        &with_adjust("[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.hard]\n"),
        &["`part_adjust[0].hard`", "posts[0]", "sets no field"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.easy]\nposition = [257.0, 600.0, 0.0]\n[part_adjust.easy.overrides]\n",
        ),
        &["`part_adjust[0].easy.overrides`", "sets no field"],
    );
}

/// C.6: overrides other than the four size fields are rejected naming the field.
#[test]
fn adjust_rejects_non_size_overrides() {
    for (field, value) in [
        ("height", "40.0"),
        ("material", "\"rubber_black\""),
        ("color", "\"#ffffff\""),
    ] {
        let text = with_adjust(&format!(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.hard.overrides]\n{field} = {value}\n"
        ));
        assert_err_has(
            &text,
            &[
                &format!("`part_adjust[0].hard.overrides.{field}`"),
                "upper_ring",
            ],
        );
    }
}

/// C.6: a size override must apply to the part's kind and be in range.
#[test]
fn adjust_size_override_kind_and_range() {
    // `diameter` does not apply to a rubber ring.
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.hard.overrides]\ndiameter = 30.0\n",
        ),
        &["`part_adjust[0].hard.overrides.diameter`", "rubber_ring"],
    );
    // A section outside the size range.
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.easy.overrides]\nsection = 0.0\n",
        ),
        &["part_adjust[0].easy.overrides", "section"],
    );
    // An unknown ring size fails resolution.
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.easy.overrides]\nring_size = \"ring_999\"\n",
        ),
        &["part_adjust[0].easy", "ring_999"],
    );
}

/// C.6: a `posts[N]` target takes only `position` and `overrides.diameter`.
#[test]
fn adjust_post_target_fields() {
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy]\nrotation_deg = [0.0, 0.0, 10.0]\n",
        ),
        &["`part_adjust[0].easy.rotation_deg`", "posts[0]"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy.overrides]\nring_size = \"ring_8\"\n",
        ),
        &["`part_adjust[0].easy.overrides.ring_size`", "posts[0]"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy.overrides]\ndiameter = 0.0\n",
        ),
        &["part_adjust[0].easy.overrides", "diameter"],
    );
}

/// C.6: positions and rotations are finite and in range.
#[test]
fn adjust_position_and_rotation_range() {
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy]\nposition = [6000.0, 1.0, 0.0]\n",
        ),
        &["`part_adjust[0].easy.position[0]`"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"upper_ring\"\n[part_adjust.hard]\nrotation_deg = [0.0, 0.0, 400.0]\n",
        ),
        &["`part_adjust[0].hard.rotation_deg[2]`", "upper_ring"],
    );
    assert_err_has(
        &with_adjust(
            "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy]\nposition = [nan, 1.0, 0.0]\n",
        ),
        &["part_adjust[0].easy.position[0]", "finite"],
    );
}

/// C.6: a part that takes its position from its bound element cannot move; its size can
/// change.
#[test]
fn adjust_bound_part_position() {
    let parts = "[[mechs]]\nid = \"bumper_1\"\nkind = \"bumper\"\nposition = [257.0, 800.0, 0.0]\n\
                 [[parts]]\nid = \"pop\"\nkind = \"pop_bumper\"\nbind = \"bumper_1\"\n";
    let moved = format!(
        "{parts}[[part_adjust]]\npart = \"pop\"\n[part_adjust.hard]\nposition = [257.0, 810.0, 0.0]\n"
    );
    assert_err_has(
        &with_adjust(&moved),
        &["`part_adjust[0].hard.position`", "pop"],
    );
    let resized = format!(
        "{parts}[[part_adjust]]\npart = \"pop\"\n[part_adjust.hard.overrides]\ndiameter = 70.0\n"
    );
    let t = TableManifest::from_toml_str(&with_adjust(&resized)).unwrap();
    let hard = t.adjusted_parts(&layout(), Difficulty::Hard).unwrap();
    let pop = hard.iter().find(|p| p.name == "pop").unwrap();
    assert_eq!(pop.fields.diameter, Some(70.0));
    assert_eq!(pop.placement.position, [257.0, 800.0, 0.0]);
}

/// C (unknown keys): unknown keys in an entry, a variant or its overrides are rejected.
#[test]
fn adjust_unknown_keys() {
    for (body, key) in [
        (
            "part = \"posts[0]\"\nfoo = 1\n[part_adjust.easy]\nposition = [56.0, 352.0, 0.0]\n",
            "foo",
        ),
        (
            "part = \"posts[0]\"\n[part_adjust.normal]\nposition = [56.0, 352.0, 0.0]\n",
            "normal",
        ),
        (
            "part = \"posts[0]\"\n[part_adjust.easy]\nscale = 2.0\n",
            "scale",
        ),
        (
            "part = \"posts[0]\"\n[part_adjust.easy.overrides]\nwobble = 2.0\n",
            "wobble",
        ),
    ] {
        let e = TableManifest::from_toml_str(&with_adjust(&format!("[[part_adjust]]\n{body}")))
            .unwrap_err();
        assert!(matches!(e, SchemaError::Parse(_)), "{e}");
        assert!(e.to_string().contains(key), "{e}");
    }
}

/// R11 / C.6: at most `MAX_PART_ADJUST` entries.
#[test]
fn adjust_entry_limit() {
    assert_eq!(MAX_PART_ADJUST, 256);
    let mut t = table();
    let extra = PartAdjustDef {
        part: "posts[0]".into(),
        easy: Some(PlacementVariant {
            position: Some([56.0, 352.0, 0.0]),
            ..PlacementVariant::default()
        }),
        hard: None,
    };
    t.part_adjust = vec![extra; MAX_PART_ADJUST + 1];
    let e = t.to_toml_string().unwrap_err().to_string();
    assert!(e.contains("`part_adjust`") && e.contains("257"), "{e}");
}

// ---------------------------------------------------------------------------
// Difficulty-aware resolution (D).
// ---------------------------------------------------------------------------

/// D: Normal resolves exactly as `all_parts`.
#[test]
fn normal_is_the_base() {
    let (t, l) = (table(), layout());
    assert_eq!(
        t.adjusted_parts(&l, Difficulty::Normal).unwrap(),
        t.all_parts(&l).unwrap()
    );
    let (nt, nl) = t.at_difficulty(&l, Difficulty::Normal).unwrap();
    assert_eq!(nl, l);
    assert!(nt.part_adjust.is_empty());
    let mut expect = t.clone();
    expect.part_adjust.clear();
    assert_eq!(nt, expect);
}

/// D: Easy and Hard keep every part in order and change only the adjusted ones.
#[test]
fn variants_change_only_their_parts() {
    let (t, l) = (table(), layout());
    let base = t.all_parts(&l).unwrap();
    let pos = |v: &[pin_core::schema::ResolvedPart], name: &str| {
        v.iter().find(|p| p.name == name).unwrap().clone()
    };
    for d in [Difficulty::Easy, Difficulty::Hard] {
        let v = t.adjusted_parts(&l, d).unwrap();
        assert_eq!(
            v.iter().map(|p| &p.name).collect::<Vec<_>>(),
            base.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "{d:?} order"
        );
        for (a, b) in v.iter().zip(&base) {
            if !matches!(a.name.as_str(), "posts[0]" | "posts[1]" | "upper_ring") {
                assert_eq!(a, b, "{d:?} {}", a.name);
            }
        }
    }
    let easy = t.adjusted_parts(&l, Difficulty::Easy).unwrap();
    let hard = t.adjusted_parts(&l, Difficulty::Hard).unwrap();
    assert_eq!(
        pos(&easy, "posts[0]").placement.position,
        [56.0, 352.0, 0.0]
    );
    assert_eq!(pos(&easy, "posts[0]").fields.diameter, Some(10.0));
    assert_eq!(
        pos(&hard, "posts[0]").placement.position,
        [64.0, 346.0, 0.0]
    );
    assert_eq!(pos(&hard, "posts[0]").fields.diameter, Some(12.0));
    assert_eq!(
        pos(&hard, "posts[1]").placement.position,
        [450.0, 346.0, 0.0]
    );
    let ring = |v: &[pin_core::schema::ResolvedPart]| pos(v, "upper_ring");
    assert_eq!(ring(&base).fields.ring_size.as_deref(), Some("ring_25"));
    assert_eq!(ring(&easy).fields.ring_size.as_deref(), Some("ring_32"));
    assert_eq!(ring(&easy).fields.inner_diameter, Some(31.8));
    assert_eq!(ring(&easy).placement, ring(&base).placement);
    assert_eq!(ring(&hard).fields.ring_size.as_deref(), Some("ring_19"));
    assert_eq!(ring(&hard).placement.position, [257.0, 610.0, 0.0]);
    assert_eq!(ring(&hard).placement.rotation_deg, [0.0, 0.0, 15.0]);
    assert_eq!(ring(&hard).kind, PartKind::RubberRing);
}

/// D: `at_difficulty` applies variants to `layout.posts[N]` and to `[[parts]]`, empties
/// `part_adjust`, and its output round-trips.
#[test]
fn at_difficulty_applies_and_round_trips() {
    let (t, l) = (table(), layout());
    let (ht, hl) = t.at_difficulty(&l, Difficulty::Hard).unwrap();
    assert!(ht.part_adjust.is_empty());
    assert_eq!(hl.posts[0].position, [64.0, 346.0]);
    assert_eq!(hl.posts[0].radius, 6.0);
    assert_eq!(hl.posts[1].position, [450.0, 346.0]);
    assert_eq!(hl.posts[1].radius, 5.0);
    assert_eq!(hl.walls, l.walls);
    let ring = &ht.parts[0];
    assert_eq!(ring.position, Some([257.0, 610.0, 0.0]));
    assert_eq!(ring.rotation_deg, [0.0, 0.0, 15.0]);
    assert_eq!(
        ring.overrides.as_ref().unwrap().ring_size.as_deref(),
        Some("ring_19")
    );
    for d in Difficulty::ALL {
        let (dt, dl) = t.at_difficulty(&l, d).unwrap();
        let text = dt.to_toml_string().unwrap();
        assert!(!text.contains("part_adjust"));
        assert_eq!(TableManifest::from_toml_str(&text).unwrap(), dt);
        assert_eq!(
            LayoutManifest::from_toml_str(&dl.to_toml_string().unwrap()).unwrap(),
            dl
        );
    }
}

/// D: a `posts[N]` past the layout's posts names `part_adjust[i].part`.
#[test]
fn post_index_out_of_range() {
    let text = with_adjust(
        "[[part_adjust]]\npart = \"posts[0]\"\n[part_adjust.easy]\nposition = [56.0, 352.0, 0.0]\n\
         [[part_adjust]]\npart = \"posts[7]\"\n[part_adjust.hard]\nposition = [60.0, 400.0, 0.0]\n",
    );
    let t = TableManifest::from_toml_str(&text).unwrap();
    let l = layout();
    for d in Difficulty::ALL {
        let e = t.at_difficulty(&l, d).unwrap_err().to_string();
        assert!(
            e.contains("`part_adjust[1].part`") && e.contains("posts[7]"),
            "{e}"
        );
    }
    let e = t
        .adjusted_parts(&l, Difficulty::Hard)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("`part_adjust[1].part`") && e.contains("hard"),
        "{e}"
    );
    let e = t
        .check_adjustments(&l, &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    assert!(e.contains("easy") && e.contains("posts[7]"), "{e}");
}

// ---------------------------------------------------------------------------
// check_adjustments (R3, D).
// ---------------------------------------------------------------------------

/// Parses the fixture with `from` replaced by `to`.
fn fixture_with(from: &str, to: &str) -> TableManifest {
    assert!(TABLE_GAME.contains(from), "{from}");
    TableManifest::from_toml_str(&TABLE_GAME.replacen(from, to, 1)).unwrap()
}

/// Deliverable 5 / D: every fixture variant passes (Easy, Normal, Hard).
#[test]
fn fixture_variants_pass() {
    table()
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap();
}

/// Acceptance "pierces a wall": a hard post variant across a guide wall is rejected.
#[test]
fn hard_variant_piercing_a_wall_is_rejected() {
    let t = fixture_with(
        "position = [64.0, 346.0, 0.0]",
        "position = [62.0, 300.0, 0.0]",
    );
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "posts[0]", "pierces", "`walls[1]`"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
    // The right guide.
    let t = fixture_with(
        "position = [450.0, 346.0, 0.0]",
        "position = [458.0, 300.0, 0.0]",
    );
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "posts[1]", "pierces", "`walls[2]`"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// D (piercing): a variant overlapping another post is rejected naming it.
#[test]
fn variant_overlapping_a_post_is_rejected() {
    let t = fixture_with(
        "position = [450.0, 346.0, 0.0]",
        "position = [70.0, 350.0, 0.0]",
    );
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "pierces", "posts[0]", "posts[1]"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// D (inside the playfield): a variant off the playfield is rejected.
#[test]
fn variant_leaving_the_playfield_is_rejected() {
    let t = fixture_with(
        "position = [257.0, 610.0, 0.0]",
        "position = [257.0, 1200.0, 0.0]",
    );
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "upper_ring", "outside the playfield"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// Acceptance "leaves the cabinet": a variant whose top is above the glass is rejected.
#[test]
fn variant_above_the_glass_is_rejected() {
    let t = fixture_with(
        "position = [257.0, 610.0, 0.0]",
        "position = [257.0, 610.0, 90.0]",
    );
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "upper_ring", "cabinet", "glass"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// D (cabinet contains table): a `CabinetGeometry::validate` failure is wrapped.
#[test]
fn cabinet_rejection_is_wrapped() {
    let mut l = layout();
    l.playfield.width = 3000.0;
    let e = table()
        .check_adjustments(&l, &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    assert!(e.contains("easy") && e.contains("cabinet"), "{e}");
}

/// D (wall height): posts, walls and guides need a positive height.
#[test]
fn missing_wall_height_is_rejected() {
    let mut l = layout();
    l.playfield.wall_height = 0.0;
    let e = table()
        .check_adjustments(&l, &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["easy", "walls[0]", "wall height"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// D (order): an Easy failure is reported before a Hard one; a Normal (base) failure is
/// reported between them.
#[test]
fn easy_failure_reported_before_hard() {
    let text = TABLE_GAME
        .replacen(
            "position = [56.0, 352.0, 0.0]",
            "position = [56.0, 1100.0, 0.0]",
            1,
        )
        .replacen(
            "position = [64.0, 346.0, 0.0]",
            "position = [62.0, 300.0, 0.0]",
            1,
        );
    let t = TableManifest::from_toml_str(&text).unwrap();
    let e = t
        .check_adjustments(&layout(), &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("invalid manifest: easy"), "{e}");
    assert!(e.contains("outside the playfield"), "{e}");
    // A base post off the playfield fails on Normal before any Hard failure.
    let mut l = layout();
    l.posts[1].position = [454.0, 2000.0];
    let t = fixture_with(
        "position = [64.0, 346.0, 0.0]",
        "position = [62.0, 300.0, 0.0]",
    );
    let e = t
        .check_adjustments(&l, &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    // posts[1] is adjusted on Easy, so Easy passes; Normal fails at posts[1].
    assert!(e.contains("normal") && e.contains("posts[1]"), "{e}");
}

/// D (piercing): a contact the base placement already has (a post on a wall's end) is the
/// author's design and passes on every difficulty; a variant may not add a new one.
#[test]
fn base_contacts_allowed_new_ones_rejected() {
    let mut l = layout();
    l.posts[0].position = [60.0, 330.0];
    let t = table();
    t.check_adjustments(&l, &cabinet(), GLASS_MM).unwrap();
    let t = fixture_with(
        "position = [450.0, 346.0, 0.0]",
        "position = [458.0, 300.0, 0.0]",
    );
    let e = t
        .check_adjustments(&l, &cabinet(), GLASS_MM)
        .unwrap_err()
        .to_string();
    for n in ["hard", "posts[1]", "pierces", "`walls[2]`"] {
        assert!(e.contains(n), "{e} lacks {n}");
    }
}

/// D / acceptance "every shipped bundle still validates unchanged": each shipped table
/// passes `check_adjustments` with its own cabinet and glass (all three difficulties are
/// its base placement).
#[test]
fn shipped_tables_pass_check_adjustments() {
    use pin_core::schema::{CabinetManifest, GlassManifest};
    for (name, table, layout, cabinet, glass) in [
        (
            "apex_circuit",
            include_str!("../../../tables/apex_circuit/table.toml"),
            include_str!("../../../tables/apex_circuit/layout.toml"),
            include_str!("../../../tables/apex_circuit/cabinet.toml"),
            include_str!("../../../tables/apex_circuit/glass.toml"),
        ),
        (
            "feature_lab",
            include_str!("../../../tables/feature_lab/table.toml"),
            include_str!("../../../tables/feature_lab/layout.toml"),
            include_str!("../../../tables/feature_lab/cabinet.toml"),
            include_str!("../../../tables/feature_lab/glass.toml"),
        ),
        (
            "greybox",
            include_str!("../../../tables/greybox/table.toml"),
            include_str!("../../../tables/greybox/layout.toml"),
            include_str!("../../../tables/greybox/cabinet.toml"),
            include_str!("../../../tables/greybox/glass.toml"),
        ),
        (
            "sky_deck",
            include_str!("../../../tables/sky_deck/table.toml"),
            include_str!("../../../tables/sky_deck/layout.toml"),
            include_str!("../../../tables/sky_deck/cabinet.toml"),
            include_str!("../../../tables/sky_deck/glass.toml"),
        ),
    ] {
        let t = TableManifest::from_toml_str(table).unwrap();
        let l = LayoutManifest::from_toml_str(layout).unwrap();
        let c = CabinetManifest::from_toml_str(cabinet)
            .unwrap()
            .resolve()
            .unwrap();
        let g = GlassManifest::from_toml_str(glass).unwrap();
        t.check_adjustments(&l, &c, g.height)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            t.adjusted_parts(&l, Difficulty::Hard).unwrap(),
            t.all_parts(&l).unwrap(),
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------------
// Shipped bundles (R4).
// ---------------------------------------------------------------------------

/// Acceptance "every shipped bundle still validates unchanged": no `[game]`, no adjust
/// blocks, and the writer emits neither key.
#[test]
fn shipped_bundles_unchanged() {
    for (name, text) in [
        (
            "apex_circuit",
            include_str!("../../../tables/apex_circuit/table.toml"),
        ),
        (
            "feature_lab",
            include_str!("../../../tables/feature_lab/table.toml"),
        ),
        (
            "greybox",
            include_str!("../../../tables/greybox/table.toml"),
        ),
        (
            "sky_deck",
            include_str!("../../../tables/sky_deck/table.toml"),
        ),
        ("fixture", include_str!("../fixtures/table.toml")),
    ] {
        let t = TableManifest::from_toml_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(t.game.is_none() && t.part_adjust.is_empty(), "{name}");
        let out = t.to_toml_string().unwrap();
        // The tables use the word in ids (`scene_game_over`), so check keys and headers.
        let v: toml::Table = toml::from_str(&out).unwrap();
        assert!(
            !v.contains_key("game") && !v.contains_key("part_adjust"),
            "{name}"
        );
        assert!(
            !out.lines().any(|l| l.trim_start().starts_with("[game")
                || l.trim_start().starts_with("game")
                || l.contains("part_adjust")),
            "{name}"
        );
        assert_eq!(TableManifest::from_toml_str(&out).unwrap(), t, "{name}");
    }
}

// ---------------------------------------------------------------------------
// Property tests (R11, deliverable 8).
// ---------------------------------------------------------------------------

/// Fragments that steer random text into the new sections.
const FRAGMENTS: [&str; 10] = [
    "[game]\n",
    "[[part_adjust]]\n",
    "[part_adjust.easy]\n",
    "[part_adjust.hard.overrides]\n",
    "part = \"posts[0]\"\n",
    "position = [1.0, 2.0, 0.0]\n",
    "trough_switches = [\"trough_1\"]\n",
    "modes = [\"arcade\"]\n",
    "balls_per_game = 99\n",
    "diameter = 4.0\n",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// R11: random bytes never panic the parser.
    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = TableManifest::from_toml_str(&String::from_utf8_lossy(&bytes));
    }

    /// R11: the fixture with `[game]` / `[[part_adjust]]` fragments and random bytes spliced
    /// in never panics, and whatever parses re-serialises.
    #[test]
    fn spliced_fragments_never_panic(
        pos in any::<prop::sample::Index>(),
        len in 0usize..60,
        pick in proptest::collection::vec(0usize..FRAGMENTS.len(), 0..4),
        noise in proptest::collection::vec(any::<u8>(), 0..40),
    ) {
        let mut chars: Vec<char> = TABLE_GAME.chars().collect();
        let at = pos.index(chars.len());
        let end = (at + len).min(chars.len());
        let mut insert: String = pick.iter().map(|&i| FRAGMENTS[i]).collect();
        insert.push_str(&String::from_utf8_lossy(&noise));
        chars.splice(at..end, insert.chars());
        let s: String = chars.into_iter().collect();
        if let Ok(t) = TableManifest::from_toml_str(&s) {
            let out = t.to_toml_string();
            prop_assert!(out.is_ok());
            let l = layout();
            let _ = t.check_adjustments(&l, &cabinet(), GLASS_MM);
        }
    }

    /// D: for random finite variant positions, `check_adjustments` passes or names the
    /// difficulty and the part; it never panics.
    #[test]
    fn random_positions_pass_or_name_difficulty_and_part(
        x in -6000.0f32..6000.0, y in -6000.0f32..6000.0, z in -100.0f32..200.0,
        which in 0usize..3, hard in any::<bool>(),
    ) {
        let mut t = table();
        let entry = &mut t.part_adjust[which];
        let name = entry.part.clone();
        let v = PlacementVariant { position: Some([x, y, z]), ..PlacementVariant::default() };
        let word = if hard { entry.hard = Some(v); "hard" } else { entry.easy = Some(v); "easy" };
        match t.check_adjustments(&layout(), &cabinet(), GLASS_MM) {
            Ok(()) => {}
            Err(e) => {
                let e = e.to_string();
                prop_assert!(e.contains(word), "{}", e);
                prop_assert!(e.contains(&name), "{}", e);
            }
        }
    }
}
