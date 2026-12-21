//! Black-box spec tests for KP-213 (issue #510, CR-029): the `table.toml` `[game]`
//! section by which a table opts into engine game flow, and the `[[part_adjust]]`
//! Easy/Hard alternative placements with their difficulty-aware resolution and
//! validation. Written from the brief's API contract alone (Independent Tester); every
//! expected value is derived from the brief and the pre-existing fixtures.

mod kp010_common;

use std::fmt::Debug;

use kp010_common::{TABLES, minimal_table};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::schema::parts::ResolvedPart;
use pin_core::schema::table::{
    DEFAULT_BALLS_PER_GAME, DEFAULT_EXTRA_BALL_VALUE, DEFAULT_GAME_MAX_PLAYERS,
    MAX_BALL_SAVE_DEFAULT_MS, MAX_BALLS_PER_GAME, MAX_EXTRA_BALL_VALUE, MAX_GAME_SWITCHES,
};
use pin_core::schema::{GameModeDef, GameSection, PartAdjustDef, PlacementVariant, SchemaError};
use pin_core::script::{Difficulty, GameMode, MAX_PLAYERS};
use pin_core::{LayoutManifest, TableManifest};
use proptest::prelude::*;

// ===================================================================== shared helpers

/// The pre-existing A.1 example table (one switch, one coil, no `[[parts]]`).
const A1_TABLE: &str = include_str!("../fixtures/table.toml");
/// The pre-existing A.3 example layout (514 x 1070, outer wall, one post at (120, 300) r 5).
const A3_LAYOUT: &str = include_str!("../fixtures/layout.toml");
/// The outer wall polyline of the A.3 layout, as written.
const OUTER_WALL: &str = "[[0.0, 0.0], [0.0, 1070.0], [514.0, 1070.0], [514.0, 0.0]]";
/// An inner wall polyline (20 mm inside the playfield edge), so that a disc can pierce
/// `walls[0]` while still lying inside the playfield.
const INNER_WALL: &str = "[[20.0, 20.0], [20.0, 1050.0], [494.0, 1050.0], [494.0, 20.0]]";
/// The inner wall's segments (closed = false).
const INNER_SEGMENTS: [([f64; 2], [f64; 2]); 3] = [
    ([20.0, 20.0], [20.0, 1050.0]),
    ([20.0, 1050.0], [494.0, 1050.0]),
    ([494.0, 1050.0], [494.0, 20.0]),
];
/// Playfield size of the A.3 layout, mm.
const PF_W: f64 = 514.0;
const PF_L: f64 = 1070.0;
/// The A.3 layout post.
const LAYOUT_POST: [f64; 2] = [120.0, 300.0];
const LAYOUT_POST_R: f64 = 5.0;

/// Switches and coils used by every `[game]` test table. Numbers start at 31 so they
/// never collide with the cabinet switches 1..=8.
const DEVICES: &str = r#"
[[switches]]
id = "trough_1"
number = 31
kind = "trough"

[[switches]]
id = "trough_2"
number = 32
kind = "trough"

[[switches]]
id = "trough_3"
number = 33
kind = "trough"

[[switches]]
id = "shooter"
number = 34
kind = "rollover"

[[switches]]
id = "outlane_l"
number = 35
kind = "rollover"

[[switches]]
id = "outlane_r"
number = 36
kind = "rollover"

[[switches]]
id = "drain"
number = 37
kind = "opto"

[[switches]]
id = "s1"
number = 41
kind = "rollover"

[[switches]]
id = "s2"
number = 42
kind = "rollover"

[[switches]]
id = "s3"
number = 43
kind = "rollover"

[[switches]]
id = "s4"
number = 44
kind = "rollover"

[[switches]]
id = "s5"
number = 45
kind = "rollover"

[[switches]]
id = "s6"
number = 46
kind = "rollover"

[[switches]]
id = "s7"
number = 47
kind = "rollover"

[[switches]]
id = "s8"
number = 48
kind = "rollover"

[[switches]]
id = "s9"
number = 49
kind = "rollover"

[[coils]]
id = "trough_eject"
number = 31
kind = "kicker"

[[coils]]
id = "auto_launch"
number = 32
kind = "autoplunger"
"#;

/// The required `[game]` keys and their default test values, in write order.
const REQUIRED: [(&str, &str); 4] = [
    ("trough_switches", r#"["trough_1", "trough_2", "trough_3"]"#),
    ("shooter_switch", r#""shooter""#),
    ("drain_switch", r#""drain""#),
    ("serve_coil", r#""trough_eject""#),
];

/// `[game]` body: the required keys (each replaced by `set` when named there, dropped when
/// named in `omit`), then every other `set` key.
fn game_body(set: &[(&str, &str)], omit: &[&str]) -> String {
    let mut lines = Vec::new();
    for (k, v) in REQUIRED {
        if omit.contains(&k) {
            continue;
        }
        let v = set.iter().find(|(sk, _)| *sk == k).map_or(v, |(_, sv)| *sv);
        lines.push(format!("{k} = {v}"));
    }
    for (k, v) in set {
        if !REQUIRED.iter().any(|(rk, _)| rk == k) {
            lines.push(format!("{k} = {v}"));
        }
    }
    lines.join("\n")
}

/// A complete table.toml text with the test devices and a `[game]` section.
fn game_src(set: &[(&str, &str)], omit: &[&str]) -> String {
    minimal_table(&format!("{DEVICES}\n[game]\n{}\n", game_body(set, omit)))
}

fn parse(src: &str) -> Result<TableManifest, SchemaError> {
    TableManifest::from_toml_str(src)
}

fn parse_ok(src: &str) -> TableManifest {
    match parse(src) {
        Ok(t) => t,
        Err(e) => panic!("expected the table to parse, got: {e}\n---\n{src}"),
    }
}

/// The Display text of an expected error.
fn err_of<T: Debug>(r: Result<T, SchemaError>) -> String {
    match r {
        Err(e) => e.to_string(),
        Ok(v) => panic!("expected an error, got Ok({v:?})"),
    }
}

/// Asserts the result is an error whose text contains every needle.
fn assert_err_contains<T: Debug>(r: Result<T, SchemaError>, needles: &[&str], ctx: &str) {
    let m = err_of(r);
    for n in needles {
        assert!(m.contains(n), "[{ctx}] error text lacks `{n}`: {m}");
    }
}

fn game_of(t: &TableManifest) -> &GameSection {
    t.game.as_ref().expect("[game] present")
}

/// The eight modes in `GameMode::index` order, built from `from_index`.
fn all_modes_in_index_order() -> Vec<GameMode> {
    (0u8..8)
        .map(|i| GameMode::from_index(i).expect("index 0..8 is a mode"))
        .collect()
}

/// A list of `n` known spare switch ids (`s1`..).
fn spare_list(n: usize) -> String {
    let v: Vec<String> = (1..=n).map(|i| format!("\"s{i}\"")).collect();
    format!("[{}]", v.join(", "))
}

// ---------------------------------------------------------------- part_adjust helpers

/// The A.1 table plus `extra` (appended `[[parts]]` / `[[part_adjust]]` text).
fn a1_with(extra: &str) -> String {
    format!("{A1_TABLE}\n{extra}\n")
}

/// One unbound `[[parts]]` entry.
fn part(id: &str, kind: &str, pos: [f32; 3]) -> String {
    format!(
        "[[parts]]\nid = \"{id}\"\nkind = \"{kind}\"\nposition = [{:?}, {:?}, {:?}]\n\n",
        pos[0], pos[1], pos[2]
    )
}

/// One `[[part_adjust]]` entry; `easy` / `hard` are variant bodies (key lines).
fn adjust(target: &str, easy: Option<&str>, hard: Option<&str>) -> String {
    let mut s = format!("[[part_adjust]]\npart = \"{target}\"\n");
    if let Some(b) = easy {
        s.push_str(&format!("[part_adjust.easy]\n{b}\n"));
    }
    if let Some(b) = hard {
        s.push_str(&format!("[part_adjust.hard]\n{b}\n"));
    }
    s.push('\n');
    s
}

fn pos_line(x: f32, y: f32, z: f32) -> String {
    format!("position = [{x:?}, {y:?}, {z:?}]")
}

/// The base "op" post used by the adjustment tests.
const OP_AT: [f32; 3] = [300.0, 500.0, 0.0];

fn op_part() -> String {
    part("op", "post", OP_AT)
}

fn layout_plain() -> LayoutManifest {
    LayoutManifest::from_toml_str(A3_LAYOUT).expect("A.3 layout parses")
}

/// The A.3 layout with its wall moved 20 mm inside the playfield edge (still `walls[0]`).
fn layout_inner() -> LayoutManifest {
    assert!(
        A3_LAYOUT.contains(OUTER_WALL),
        "A.3 layout wall text changed"
    );
    LayoutManifest::from_toml_str(&A3_LAYOUT.replace(OUTER_WALL, INNER_WALL))
        .expect("inner-wall layout parses")
}

fn cabinet() -> CabinetGeometry {
    CabinetGeometry::default_preset().expect("default cabinet preset")
}

fn find<'a>(parts: &'a [ResolvedPart], name: &str) -> &'a ResolvedPart {
    parts
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no resolved part `{name}`"))
}

/// Calibrated glass height (brief section 7): the passing value with the largest margin
/// (the middle of the passing probes) among 20.0..=200.0 mm in 5 mm steps, for the base
/// table with no `part_adjust`.
fn calibrated_glass() -> f32 {
    let t = parse_ok(&a1_with(&op_part()));
    let l = layout_plain();
    let cab = cabinet();
    let passing: Vec<f32> = (0..=36)
        .map(|i| 20.0 + 5.0 * i as f32)
        .filter(|g| t.check_adjustments(&l, &cab, *g).is_ok())
        .collect();
    assert!(
        !passing.is_empty(),
        "API mismatch: no glass_height_mm in 20..=200 lets the Normal-only base table pass \
         check_adjustments; last error: {:?}",
        t.check_adjustments(&l, &cab, 200.0)
    );
    passing[passing.len() / 2]
}

/// The base "op" post's resolved radius and height (diameter / 2, height).
fn op_radius_height() -> (f64, f64) {
    let t = parse_ok(&a1_with(&op_part()));
    let parts = t.all_parts(&layout_plain()).expect("base resolves");
    let op = find(&parts, "op");
    let d = op.fields.diameter.expect("a post has a diameter");
    let h = op.fields.height.expect("a post has a height with a layout");
    (f64::from(d) / 2.0, f64::from(h))
}

/// Distance from `p` to the segment `a`-`b`.
fn seg_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a[0] + t * dx, a[1] + t * dy);
    ((p[0] - cx).powi(2) + (p[1] - cy).powi(2)).sqrt()
}

// ===================================================================== 1. [game] defaults

/// Requirement 1 (deliverable "[game]" defaults): a `[game]` with only the required keys
/// gets balls_per_game 3, max_players 4, ball_save_default_ms 0, extra_ball_value 100000,
/// launch None, empty outlane_switches and modes; every mode supported in index order.
#[test]
fn spec_game_defaults_required_keys_only() {
    let t = parse_ok(&game_src(&[], &[]));
    let g = game_of(&t);
    assert_eq!(g.balls_per_game, 3);
    assert_eq!(g.max_players, 4);
    assert_eq!(g.ball_save_default_ms, 0);
    assert_eq!(g.extra_ball_value, 100_000);
    assert_eq!(g.launch, None);
    assert!(g.outlane_switches.is_empty());
    assert!(g.modes.is_empty());
    assert_eq!(g.trough_switches, vec!["trough_1", "trough_2", "trough_3"]);
    assert_eq!(g.shooter_switch, "shooter");
    assert_eq!(g.drain_switch, "drain");
    assert_eq!(g.serve_coil, "trough_eject");
    let all = all_modes_in_index_order();
    assert_eq!(all.len(), 8);
    assert_eq!(g.supported_modes(), all);
    for m in all {
        assert!(g.supports(m), "{m:?}");
    }
    assert!(t.part_adjust.is_empty());
}

/// Requirement 1: the constants exist with the stated values.
#[test]
fn spec_game_defaults_constants() {
    assert_eq!(DEFAULT_BALLS_PER_GAME, 3u32);
    assert_eq!(MAX_BALLS_PER_GAME, 10u32);
    assert_eq!(DEFAULT_GAME_MAX_PLAYERS, 4u32);
    assert_eq!(MAX_BALL_SAVE_DEFAULT_MS, 60_000u32);
    assert_eq!(MAX_EXTRA_BALL_VALUE, 1_000_000_000u32);
    assert_eq!(DEFAULT_EXTRA_BALL_VALUE, 100_000u32);
    assert_eq!(MAX_GAME_SWITCHES, 8usize);
}

// ===================================================================== 9. struct defaults

/// Requirement 9: the defaults a `[game]` with only required keys yields equal a
/// `GameSection` built from the default constants (struct field equality), and
/// `DEFAULT_GAME_MAX_PLAYERS` equals `pin_core::script::MAX_PLAYERS`.
#[test]
fn spec_game_struct_defaults_match_constants() {
    let t = parse_ok(&game_src(&[], &[]));
    let expected = GameSection {
        balls_per_game: DEFAULT_BALLS_PER_GAME,
        trough_switches: vec!["trough_1".into(), "trough_2".into(), "trough_3".into()],
        shooter_switch: "shooter".into(),
        outlane_switches: Vec::new(),
        drain_switch: "drain".into(),
        serve_coil: "trough_eject".into(),
        launch: None,
        max_players: DEFAULT_GAME_MAX_PLAYERS,
        ball_save_default_ms: 0,
        extra_ball_value: DEFAULT_EXTRA_BALL_VALUE,
        modes: Vec::new(),
    };
    assert_eq!(game_of(&t), &expected);
    assert_eq!(DEFAULT_GAME_MAX_PLAYERS as usize, MAX_PLAYERS);
    // `validate` is what parse runs: the parsed section validates against its table.
    expected.validate(&t).unwrap();
}

// ===================================================================== 2. [game] full

const FULL: [(&str, &str); 7] = [
    ("balls_per_game", "5"),
    ("outlane_switches", r#"["outlane_l", "outlane_r"]"#),
    ("launch", r#""auto_launch""#),
    ("max_players", "2"),
    ("ball_save_default_ms", "8000"),
    ("extra_ball_value", "250000"),
    ("modes", r#"["arcade", "tournament", "standard"]"#),
];

/// Requirement 2 (deliverable "[game]" every key): every key set parses to the stated
/// values; supported_modes is in index order regardless of written order; supports() is
/// false for unlisted modes; the manifest round-trips.
#[test]
fn spec_game_full_every_key() {
    let mut set = FULL.to_vec();
    set.push(("trough_switches", r#"["trough_1", "trough_2"]"#));
    let t = parse_ok(&game_src(&set, &[]));
    let g = game_of(&t);
    assert_eq!(g.balls_per_game, 5);
    assert_eq!(g.trough_switches, vec!["trough_1", "trough_2"]);
    assert_eq!(g.shooter_switch, "shooter");
    assert_eq!(g.outlane_switches, vec!["outlane_l", "outlane_r"]);
    assert_eq!(g.drain_switch, "drain");
    assert_eq!(g.serve_coil, "trough_eject");
    assert_eq!(g.launch.as_deref(), Some("auto_launch"));
    assert_eq!(g.max_players, 2);
    assert_eq!(g.ball_save_default_ms, 8000);
    assert_eq!(g.extra_ball_value, 250_000);
    assert_eq!(g.modes.len(), 3);
    for m in [
        GameModeDef::Arcade,
        GameModeDef::Tournament,
        GameModeDef::Standard,
    ] {
        assert!(g.modes.contains(&m), "{m:?}");
    }
    assert_eq!(
        g.supported_modes(),
        vec![GameMode::Standard, GameMode::Arcade, GameMode::Tournament]
    );
    for m in all_modes_in_index_order() {
        let listed = matches!(
            m,
            GameMode::Standard | GameMode::Arcade | GameMode::Tournament
        );
        assert_eq!(g.supports(m), listed, "{m:?}");
    }
    let text = t.to_toml_string().unwrap();
    assert_eq!(parse_ok(&text), t, "round trip\n{text}");
}

/// Requirement 2: every mode's snake_case TOML name maps to its `GameMode`, and
/// `GameModeDef` converts to and from `GameMode`.
#[test]
fn spec_game_full_mode_names() {
    let names = [
        ("standard", GameMode::Standard),
        ("practice", GameMode::Practice),
        ("arcade", GameMode::Arcade),
        ("one_ball", GameMode::OneBall),
        ("time", GameMode::Time),
        ("flips", GameMode::Flips),
        ("distance", GameMode::Distance),
        ("tournament", GameMode::Tournament),
    ];
    for (name, mode) in names {
        let modes = format!("[\"{name}\"]");
        let t = parse_ok(&game_src(&[("modes", modes.as_str())], &[]));
        let g = game_of(&t);
        assert_eq!(g.supported_modes(), vec![mode], "{name}");
        assert_eq!(g.modes, vec![GameModeDef::from(mode)], "{name}");
        assert_eq!(GameModeDef::from(mode).mode(), mode);
        let text = t.to_toml_string().unwrap();
        assert!(text.contains(name), "serialised name `{name}`:\n{text}");
    }
    // Every mode listed in reverse order still comes back in index order.
    let rev: Vec<String> = names
        .iter()
        .rev()
        .map(|(n, _)| format!("\"{n}\""))
        .collect();
    let list = format!("[{}]", rev.join(", "));
    let t = parse_ok(&game_src(&[("modes", list.as_str())], &[]));
    assert_eq!(game_of(&t).supported_modes(), all_modes_in_index_order());
}

// ===================================================================== 3. invalid [game]

/// Asserts `set` accepted.
fn game_ok(set: &[(&str, &str)]) -> TableManifest {
    parse_ok(&game_src(set, &[]))
}

/// Asserts `set` rejected with every needle in the text.
fn game_bad(set: &[(&str, &str)], needles: &[&str]) {
    let src = game_src(set, &[]);
    assert_err_contains(parse(&src), needles, &format!("{set:?}"));
}

/// Acceptance "each invalid field yields a named error" (C.1): balls_per_game outside
/// 1..=10 is rejected naming `game.balls_per_game`; 1 and 10 are accepted.
#[test]
fn spec_invalid_game_balls_per_game_range() {
    game_bad(&[("balls_per_game", "0")], &["game.balls_per_game"]);
    game_bad(&[("balls_per_game", "11")], &["game.balls_per_game"]);
    assert_eq!(
        game_of(&game_ok(&[("balls_per_game", "1")])).balls_per_game,
        1
    );
    assert_eq!(
        game_of(&game_ok(&[("balls_per_game", "10")])).balls_per_game,
        10
    );
}

/// Acceptance "each invalid field yields a named error" (C.1): max_players outside 1..=4.
#[test]
fn spec_invalid_game_max_players_range() {
    game_bad(&[("max_players", "0")], &["game.max_players"]);
    game_bad(&[("max_players", "5")], &["game.max_players"]);
    assert_eq!(game_of(&game_ok(&[("max_players", "1")])).max_players, 1);
    assert_eq!(game_of(&game_ok(&[("max_players", "4")])).max_players, 4);
}

/// Acceptance "each invalid field yields a named error" (C.1): ball_save_default_ms > 60000.
#[test]
fn spec_invalid_game_ball_save_range() {
    game_bad(
        &[("ball_save_default_ms", "60001")],
        &["game.ball_save_default_ms"],
    );
    let t = game_ok(&[("ball_save_default_ms", "60000")]);
    assert_eq!(game_of(&t).ball_save_default_ms, 60_000);
}

/// Acceptance "each invalid field yields a named error" (C.1): extra_ball_value > 1e9.
#[test]
fn spec_invalid_game_extra_ball_value_range() {
    game_bad(
        &[("extra_ball_value", "1000000001")],
        &["game.extra_ball_value"],
    );
    let t = game_ok(&[("extra_ball_value", "1000000000")]);
    assert_eq!(game_of(&t).extra_ball_value, 1_000_000_000);
    let t = game_ok(&[("extra_ball_value", "0")]);
    assert_eq!(game_of(&t).extra_ball_value, 0);
}

/// Acceptance "each invalid field yields a named error" (C.1): negative and string values
/// of every integer key fail with a Parse error whose text contains the key.
#[test]
fn spec_invalid_game_wrong_type_names_key() {
    for key in [
        "balls_per_game",
        "max_players",
        "ball_save_default_ms",
        "extra_ball_value",
    ] {
        for v in ["-1", "\"three\""] {
            let src = game_src(&[(key, v)], &[]);
            match parse(&src) {
                Err(e @ SchemaError::Parse(_)) => {
                    let m = e.to_string();
                    assert!(m.contains(key), "{key} = {v}: {m}");
                }
                other => panic!("{key} = {v}: expected Parse, got {other:?}"),
            }
        }
    }
}

/// Acceptance "each invalid field yields a named error" (C.2): trough_switches empty or
/// longer than 8 rejected; 1 and 8 accepted; outlane_switches longer than 8 rejected.
#[test]
fn spec_invalid_game_switch_list_lengths() {
    game_bad(&[("trough_switches", "[]")], &["game.trough_switches"]);
    game_bad(
        &[("trough_switches", spare_list(9).as_str())],
        &["game.trough_switches"],
    );
    let t = game_ok(&[("trough_switches", r#"["trough_1"]"#)]);
    assert_eq!(game_of(&t).trough_switches.len(), 1);
    let t = game_ok(&[("trough_switches", spare_list(8).as_str())]);
    assert_eq!(game_of(&t).trough_switches.len(), 8);
    game_bad(
        &[("outlane_switches", spare_list(9).as_str())],
        &["game.outlane_switches"],
    );
    let t = game_ok(&[("outlane_switches", spare_list(8).as_str())]);
    assert_eq!(game_of(&t).outlane_switches.len(), 8);
}

/// Acceptance "each invalid field yields a named error" (C.3): an unknown switch in each
/// switch key is `Invalid` naming `game.<key>` (with the index for lists) and the name.
#[test]
fn spec_invalid_game_unknown_switch_each_key() {
    for (key, value, path) in [
        (
            "trough_switches",
            r#"["trough_1", "ghost_sw"]"#,
            "game.trough_switches[1]",
        ),
        ("shooter_switch", r#""ghost_sw""#, "game.shooter_switch"),
        (
            "outlane_switches",
            r#"["outlane_l", "ghost_sw"]"#,
            "game.outlane_switches[1]",
        ),
        ("drain_switch", r#""ghost_sw""#, "game.drain_switch"),
    ] {
        let src = game_src(&[(key, value)], &[]);
        match parse(&src) {
            Err(SchemaError::Invalid(m)) => {
                assert!(m.contains(path), "{key}: {m}");
                assert!(m.contains("ghost_sw"), "{key}: {m}");
                assert!(m.contains("unknown switch"), "{key}: {m}");
            }
            other => panic!("{key}: expected Invalid, got {other:?}"),
        }
    }
    // Index 0 is carried too.
    game_bad(
        &[("trough_switches", r#"["ghost_sw"]"#)],
        &["game.trough_switches[0]", "ghost_sw"],
    );
}

/// Acceptance "each invalid field yields a named error" (C.3): serve_coil and launch must
/// name a `[[coils]]` id; a known coil is accepted for both.
#[test]
fn spec_invalid_game_unknown_coil() {
    for key in ["serve_coil", "launch"] {
        let src = game_src(&[(key, r#""ghost_coil""#)], &[]);
        match parse(&src) {
            Err(SchemaError::Invalid(m)) => {
                assert!(m.contains(&format!("game.{key}")), "{key}: {m}");
                assert!(m.contains("unknown coil"), "{key}: {m}");
                assert!(m.contains("ghost_coil"), "{key}: {m}");
            }
            other => panic!("{key}: expected Invalid, got {other:?}"),
        }
    }
    let t = game_ok(&[
        ("serve_coil", r#""auto_launch""#),
        ("launch", r#""trough_eject""#),
    ]);
    let g = game_of(&t);
    assert_eq!(g.serve_coil, "auto_launch");
    assert_eq!(g.launch.as_deref(), Some("trough_eject"));
    // A switch id is not a coil id.
    game_bad(&[("serve_coil", r#""drain""#)], &["game.serve_coil"]);
}

/// Acceptance "each invalid field yields a named error" (C.4): switch names are pairwise
/// distinct inside a list and across roles; the error names both keys.
#[test]
fn spec_invalid_game_repeated_switch() {
    game_bad(
        &[("trough_switches", r#"["trough_1", "trough_1"]"#)],
        &["game.trough_switches"],
    );
    game_bad(
        &[("outlane_switches", r#"["outlane_l", "outlane_l"]"#)],
        &["game.outlane_switches"],
    );
    game_bad(
        &[("outlane_switches", r#"["trough_2"]"#)],
        &["game.trough_switches", "game.outlane_switches"],
    );
    game_bad(
        &[("drain_switch", r#""shooter""#)],
        &["game.shooter_switch", "game.drain_switch"],
    );
    game_bad(
        &[("shooter_switch", r#""trough_3""#)],
        &["game.trough_switches", "game.shooter_switch"],
    );
    game_bad(
        &[("outlane_switches", r#"["drain"]"#)],
        &["game.outlane_switches", "game.drain_switch"],
    );
}

/// Acceptance "each invalid field yields a named error" (C.5, C intro): duplicate modes and
/// an unknown mode string are rejected naming the key.
#[test]
fn spec_invalid_game_modes() {
    game_bad(
        &[("modes", r#"["arcade", "standard", "arcade"]"#)],
        &["game.modes"],
    );
    let src = game_src(&[("modes", r#"["standard", "bogus_mode"]"#)], &[]);
    assert_err_contains(parse(&src), &["modes", "bogus_mode"], "unknown mode");
}

/// Acceptance "each invalid field yields a named error": a missing required key is
/// rejected naming it.
#[test]
fn spec_invalid_game_missing_required_key() {
    for (key, _) in REQUIRED {
        let src = game_src(&[], &[key]);
        assert_err_contains(parse(&src), &[key], &format!("missing {key}"));
    }
}

/// Contract "unknown keys are rejected everywhere": an unknown key inside `[game]` is a
/// Parse error naming it.
#[test]
fn spec_invalid_game_unknown_key() {
    let src = game_src(&[("colour_scheme", "1")], &[]);
    match parse(&src) {
        Err(e @ SchemaError::Parse(_)) => {
            assert!(e.to_string().contains("colour_scheme"), "{e}");
        }
        other => panic!("expected Parse, got {other:?}"),
    }
}

/// C: "to_toml_string refuses what parse would refuse": a manifest whose `[game]` is made
/// invalid in memory does not serialise.
#[test]
fn spec_invalid_game_to_toml_refuses() {
    let mut t = game_ok(&[]);
    t.game.as_mut().unwrap().balls_per_game = 0;
    assert_err_contains(t.to_toml_string(), &["game.balls_per_game"], "serialise");
    let mut t = game_ok(&[]);
    t.game.as_mut().unwrap().drain_switch = "ghost_sw".into();
    assert_err_contains(t.to_toml_string(), &["game.drain_switch"], "serialise");
}

// ===================================================================== 4. absent sections

/// Requirement 4: a table without `[game]` and `[[part_adjust]]` parses with `game` None
/// and `part_adjust` empty, and its serialisation contains neither section.
#[test]
fn spec_absent_no_game_no_adjust() {
    for src in [minimal_table(""), A1_TABLE.to_string()] {
        let t = parse_ok(&src);
        assert_eq!(t.game, None);
        assert!(t.part_adjust.is_empty());
        let text = t.to_toml_string().unwrap();
        assert!(!text.contains("[game]"), "{text}");
        assert!(!text.contains("part_adjust"), "{text}");
        assert_eq!(parse_ok(&text), t);
    }
}

/// Requirement 4 / contract "existing manifests parse and serialise unchanged": the A.1
/// fixture text survives parse -> to_toml_string -> parse with equal manifests, and the
/// serialisation is stable (a second write gives the same text).
#[test]
fn spec_absent_a1_fixture_round_trip_unchanged() {
    let t = parse_ok(A1_TABLE);
    let text = t.to_toml_string().unwrap();
    let back = parse_ok(&text);
    assert_eq!(back, t);
    assert_eq!(back.to_toml_string().unwrap(), text);
}

/// Acceptance "Every shipped bundle still validates unchanged (no `[game]`, no adjust
/// blocks)": all four shipped tables parse with game None and no part_adjust, and still
/// resolve their parts against their layouts.
#[test]
fn spec_absent_shipped_bundles_validate_unchanged() {
    assert_eq!(TABLES.len(), 4);
    for (name, table_src, layout_src) in TABLES {
        let t = parse_ok(table_src);
        assert_eq!(t.game, None, "{name}");
        assert!(t.part_adjust.is_empty(), "{name}");
        let text = t.to_toml_string().unwrap();
        assert!(!text.contains("[game]"), "{name}");
        assert!(!text.contains("part_adjust"), "{name}");
        assert_eq!(parse_ok(&text), t, "{name}");
        let l = LayoutManifest::from_toml_str(layout_src).unwrap();
        let all = t.all_parts(&l).unwrap();
        for d in Difficulty::ALL {
            assert_eq!(t.adjusted_parts(&l, d).unwrap(), all, "{name} {d:?}");
        }
    }
}

// ===================================================================== 5. part_adjust parsing

/// Base parts for parse tests: a post, a rubber ring and a lane guide.
fn parse_parts() -> String {
    format!(
        "{}{}{}",
        op_part(),
        part("ring", "rubber_ring", [200.0, 600.0, 0.0]),
        part("guide", "lane_guide", [400.0, 400.0, 0.0]),
    )
}

/// Parses A.1 + parse_parts + `adj`.
fn adj_table(adj: &str) -> Result<TableManifest, SchemaError> {
    parse(&a1_with(&format!("{}{adj}", parse_parts())))
}

/// Requirement 5 (deliverable "Adjustable placements"): entries for a `[[parts]]` id and
/// for `posts[0]` parse; `variant` returns the stated variant (Normal is None); variants
/// with only rotation_deg and with size overrides parse; the manifest round-trips.
#[test]
fn spec_adjust_parse_valid_entries() {
    let adj = format!(
        "{}{}{}{}",
        adjust(
            "op",
            Some(&pos_line(310.0, 510.0, 0.0)),
            Some(&format!(
                "{}\noverrides = {{ diameter = 12.0 }}",
                pos_line(320.0, 520.0, 0.0)
            )),
        ),
        adjust("posts[0]", None, Some(&pos_line(130.0, 310.0, 0.0))),
        adjust("guide", None, Some("rotation_deg = [0.0, 0.0, 15.0]")),
        adjust(
            "ring",
            Some("overrides = { ring_size = \"ring_19\" }"),
            None
        ),
    );
    let t = adj_table(&adj).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(t.part_adjust.len(), 4);

    let op = &t.part_adjust[0];
    assert_eq!(op.part, "op");
    assert_eq!(op.variant(Difficulty::Normal), None);
    let easy = op.variant(Difficulty::Easy).expect("easy");
    assert_eq!(easy.position, Some([310.0, 510.0, 0.0]));
    assert_eq!(easy.rotation_deg, None);
    assert_eq!(easy.overrides, None);
    let hard = op.variant(Difficulty::Hard).expect("hard");
    assert_eq!(hard.position, Some([320.0, 520.0, 0.0]));
    assert_eq!(hard.overrides.as_ref().and_then(|o| o.diameter), Some(12.0));
    assert_eq!(op.easy.as_ref(), Some(easy));
    assert_eq!(op.hard.as_ref(), Some(hard));

    let post = &t.part_adjust[1];
    assert_eq!(post.part, "posts[0]");
    assert_eq!(post.variant(Difficulty::Easy), None);
    assert_eq!(post.variant(Difficulty::Normal), None);
    assert_eq!(
        post.variant(Difficulty::Hard).and_then(|v| v.position),
        Some([130.0, 310.0, 0.0])
    );

    let guide = &t.part_adjust[2];
    let gv = guide.variant(Difficulty::Hard).unwrap();
    assert_eq!(gv.rotation_deg, Some([0.0, 0.0, 15.0]));
    assert_eq!(gv.position, None);

    let ring = &t.part_adjust[3];
    assert_eq!(
        ring.variant(Difficulty::Easy)
            .and_then(|v| v.overrides.as_ref())
            .and_then(|o| o.ring_size.as_deref()),
        Some("ring_19")
    );
    assert_eq!(ring.variant(Difficulty::Hard), None);

    let text = t.to_toml_string().unwrap();
    assert!(text.contains("part_adjust"), "{text}");
    assert_eq!(parse(&text).unwrap(), t, "round trip\n{text}");
}

/// Requirement 5: `PartAdjustDef` / `PlacementVariant` are plain public structs; `variant`
/// maps Easy/Hard to the fields and Normal to None.
#[test]
fn spec_adjust_variant_struct_literal() {
    let v = PlacementVariant {
        position: Some([1.0, 2.0, 3.0]),
        rotation_deg: None,
        overrides: None,
    };
    let def = PartAdjustDef {
        part: "op".into(),
        easy: None,
        hard: Some(v.clone()),
    };
    assert_eq!(def.variant(Difficulty::Hard), Some(&v));
    assert_eq!(def.variant(Difficulty::Easy), None);
    assert_eq!(def.variant(Difficulty::Normal), None);
}

/// Asserts the `adj` text is rejected with every needle in the error.
fn adj_bad(adj: &str, needles: &[&str]) {
    assert_err_contains(adj_table(adj), needles, adj);
}

/// Acceptance "each invalid field yields a named error" (C.6): unknown part id, duplicate
/// `part`, an entry with no variant and an empty variant.
#[test]
fn spec_adjust_invalid_entry_shape() {
    adj_bad(
        &adjust("ghost_part", None, Some(&pos_line(1.0, 1.0, 0.0))),
        &["part_adjust[0].part", "ghost_part"],
    );
    let dup = format!(
        "{}{}",
        adjust("op", None, Some(&pos_line(310.0, 500.0, 0.0))),
        adjust("op", Some(&pos_line(290.0, 500.0, 0.0)), None),
    );
    let m = err_of(adj_table(&dup));
    assert!(
        (m.contains("part_adjust[1]") || m.contains("part_adjust[0]")) && m.contains("part"),
        "{m}"
    );
    adj_bad(&adjust("op", None, None), &["part_adjust[0]"]);
    adj_bad(&adjust("op", None, Some("")), &["part_adjust[0].hard"]);
    adj_bad(&adjust("op", Some(""), None), &["part_adjust[0].easy"]);
    // The index is that of the offending entry.
    let second = format!(
        "{}{}",
        adjust("op", None, Some(&pos_line(310.0, 500.0, 0.0))),
        adjust("ghost_part", None, Some(&pos_line(1.0, 1.0, 0.0))),
    );
    adj_bad(&second, &["part_adjust[1].part", "ghost_part"]);
}

/// Contract "every float must be finite" (C.6): inf / nan positions and rotations in a
/// variant are rejected naming the field.
#[test]
fn spec_adjust_invalid_non_finite() {
    for bad in ["inf", "-inf", "nan"] {
        adj_bad(
            &adjust("op", Some(&format!("position = [{bad}, 500.0, 0.0]")), None),
            &["part_adjust[0].easy.position"],
        );
        adj_bad(
            &adjust(
                "op",
                None,
                Some(&format!("rotation_deg = [0.0, {bad}, 0.0]")),
            ),
            &["part_adjust[0].hard.rotation_deg"],
        );
    }
}

/// Acceptance "each invalid field yields a named error" (C.6): only size overrides are
/// allowed; height and material are rejected naming the field; a size field invalid for
/// the kind or out of range is rejected.
#[test]
fn spec_adjust_invalid_overrides() {
    adj_bad(
        &adjust("op", None, Some("overrides = { height = 40.0 }")),
        &["part_adjust[0].hard.overrides.height"],
    );
    adj_bad(
        &adjust("op", None, Some("overrides = { material = \"brass\" }")),
        &["part_adjust[0].hard.overrides.material"],
    );
    adj_bad(
        &adjust(
            "guide",
            None,
            Some("overrides = { ring_size = \"ring_19\" }"),
        ),
        &["part_adjust[0]", "ring_size"],
    );
    // Same range rules as the base field (a post diameter of 0.05 mm is out of range).
    adj_bad(
        &adjust("op", Some("overrides = { diameter = 0.05 }"), None),
        &["part_adjust[0]", "diameter"],
    );
    adj_bad(
        &adjust("op", None, Some("overrides = { wobble = 1.0 }")),
        &["wobble"],
    );
}

/// Acceptance "each invalid field yields a named error" (C.6): `posts[N]` targets accept
/// only position and overrides.diameter.
#[test]
fn spec_adjust_invalid_post_target_fields() {
    adj_bad(
        &adjust("posts[0]", None, Some("rotation_deg = [0.0, 0.0, 10.0]")),
        &["part_adjust[0]", "rotation_deg"],
    );
    adj_bad(
        &adjust(
            "posts[0]",
            None,
            Some("overrides = { ring_size = \"ring_19\" }"),
        ),
        &["part_adjust[0]", "ring_size"],
    );
    // position and diameter are fine.
    adj_table(&adjust(
        "posts[0]",
        Some(&format!(
            "{}\noverrides = {{ diameter = 12.0 }}",
            pos_line(130.0, 310.0, 0.0)
        )),
        None,
    ))
    .unwrap();
}

/// Contract "unknown keys are rejected everywhere": an unknown key in a variant and in an
/// entry is a Parse error naming it.
#[test]
fn spec_adjust_invalid_unknown_keys() {
    let in_variant = adjust(
        "op",
        None,
        Some(&format!("{}\nwobble = 1.0", pos_line(310.0, 500.0, 0.0))),
    );
    let in_entry = format!(
        "[[part_adjust]]\npart = \"op\"\nwobble = 1\n[part_adjust.hard]\n{}\n",
        pos_line(310.0, 500.0, 0.0)
    );
    let normal_key = format!(
        "[[part_adjust]]\npart = \"op\"\n[part_adjust.normal]\n{}\n",
        pos_line(310.0, 500.0, 0.0)
    );
    for (adj, key) in [
        (in_variant, "wobble"),
        (in_entry, "wobble"),
        (normal_key, "normal"),
    ] {
        match adj_table(&adj) {
            Err(e @ SchemaError::Parse(_)) => assert!(e.to_string().contains(key), "{e}"),
            other => panic!("expected Parse for `{key}`, got {other:?}\n{adj}"),
        }
    }
}

/// Acceptance "each invalid field yields a named error" (C.6): a `part` that is neither a
/// `[[parts]]` id nor `posts[N]` syntax is rejected naming `part_adjust[0].part`.
#[test]
fn spec_adjust_invalid_part_syntax() {
    for bad in ["rails[1]", "posts[]", "posts[x]", "walls[0]", ""] {
        adj_bad(
            &adjust(bad, None, Some(&pos_line(10.0, 10.0, 0.0))),
            &["part_adjust[0].part"],
        );
    }
}

/// C.6: the `posts[N]` range is checked by the layout-aware methods, not by parse.
#[test]
fn spec_adjust_post_range_not_checked_at_parse() {
    let t = adj_table(&adjust(
        "posts[7]",
        None,
        Some(&pos_line(130.0, 310.0, 0.0)),
    ));
    assert!(t.is_ok(), "{t:?}");
}

// ===================================================================== 6. adjusted_parts

/// The A.1 table with op, guide and adjustments used by the resolution tests.
fn resolution_table() -> TableManifest {
    let adj = format!(
        "{}{}{}",
        adjust(
            "op",
            Some(&format!(
                "{}\nrotation_deg = [0.0, 0.0, 20.0]\noverrides = {{ diameter = 12.0 }}",
                pos_line(310.0, 510.0, 0.0)
            )),
            Some(&pos_line(280.0, 470.0, 0.0)),
        ),
        adjust(
            "posts[0]",
            None,
            Some(&format!(
                "{}\noverrides = {{ diameter = 12.0 }}",
                pos_line(130.0, 310.0, 0.0)
            )),
        ),
        adjust("guide", None, Some("rotation_deg = [0.0, 0.0, 15.0]")),
    );
    parse_ok(&a1_with(&format!(
        "{}{}{adj}",
        op_part(),
        part("guide", "lane_guide", [400.0, 400.0, 0.0]),
    )))
}

/// Requirement 6 (D "Normal returns exactly what all_parts returns").
#[test]
fn spec_resolution_normal_equals_all_parts() {
    let t = resolution_table();
    let l = layout_plain();
    assert_eq!(
        t.adjusted_parts(&l, Difficulty::Normal).unwrap(),
        t.all_parts(&l).unwrap()
    );
}

/// Requirement 6 (D): Easy and Hard change only the targeted parts' placement and size
/// fields; every other part and the part order stay the same; a part with only a hard
/// variant is unchanged on Easy; a variant without a position keeps the base position.
#[test]
fn spec_resolution_easy_hard_change_only_targets() {
    let t = resolution_table();
    let l = layout_plain();
    let base = t.all_parts(&l).unwrap();
    let easy = t.adjusted_parts(&l, Difficulty::Easy).unwrap();
    let hard = t.adjusted_parts(&l, Difficulty::Hard).unwrap();
    let names = |v: &[ResolvedPart]| v.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&easy), names(&base));
    assert_eq!(names(&hard), names(&base));

    for (i, b) in base.iter().enumerate() {
        let (e, h) = (&easy[i], &hard[i]);
        match b.name.as_str() {
            "op" => {
                assert_eq!(e.placement.position, [310.0, 510.0, 0.0]);
                assert_eq!(e.placement.rotation_deg, [0.0, 0.0, 20.0]);
                let mut f = b.fields.clone();
                f.diameter = Some(12.0);
                assert_eq!(e.fields, f, "only the size field changes");
                assert_eq!(
                    (&e.kind, &e.style, &e.material),
                    (&b.kind, &b.style, &b.material)
                );
                assert_eq!(h.placement.position, [280.0, 470.0, 0.0]);
                assert_eq!(h.placement.rotation_deg, b.placement.rotation_deg);
                assert_eq!(h.fields, b.fields);
            }
            "posts[0]" => {
                assert_eq!(e, b, "posts[0] has no easy variant");
                assert_eq!(h.placement.position[0], 130.0);
                assert_eq!(h.placement.position[1], 310.0);
                assert_eq!(h.fields.diameter, Some(12.0));
            }
            "guide" => {
                assert_eq!(e, b, "guide has only a hard variant");
                assert_eq!(h.placement.rotation_deg, [0.0, 0.0, 15.0]);
                assert_eq!(h.placement.position, b.placement.position);
                assert_eq!(h.fields, b.fields);
            }
            _ => {
                assert_eq!(e, b, "untargeted part {} changed on Easy", b.name);
                assert_eq!(h, b, "untargeted part {} changed on Hard", b.name);
            }
        }
    }
    assert!(base.iter().any(|p| p.name == "posts[0]"));
}

/// Requirement 6 (D at_difficulty): a `posts[0]` variant moves the layout post
/// (position x,y; diameter 12 gives radius 6); the variant applies to the `[[parts]]`
/// entry; the result has part_adjust emptied and round-trips.
#[test]
fn spec_resolution_at_difficulty_applies_variants() {
    let t = resolution_table();
    let l = layout_plain();
    for d in [Difficulty::Easy, Difficulty::Hard] {
        let (t2, l2) = t.at_difficulty(&l, d).unwrap();
        assert!(t2.part_adjust.is_empty(), "{d:?}");
        let text = t2.to_toml_string().unwrap();
        assert_eq!(parse_ok(&text), t2, "{d:?} round trip");
        // What downstream validators run on: resolving it gives the adjusted parts.
        assert_eq!(
            t2.all_parts(&l2).unwrap(),
            t.adjusted_parts(&l, d).unwrap(),
            "{d:?}"
        );
        let op = t2.parts.iter().find(|p| p.id == "op").unwrap();
        match d {
            Difficulty::Easy => {
                assert_eq!(op.position, Some([310.0, 510.0, 0.0]));
                assert_eq!(op.rotation_deg, [0.0, 0.0, 20.0]);
                assert_eq!(op.overrides.as_ref().and_then(|o| o.diameter), Some(12.0));
                assert_eq!(l2, l, "no posts[0] easy variant");
            }
            _ => {
                assert_eq!(op.position, Some([280.0, 470.0, 0.0]));
                assert_eq!(l2.posts[0].position, [130.0, 310.0]);
                assert_eq!(l2.posts[0].radius, 6.0);
                assert_eq!(l2.posts.len(), l.posts.len());
                let guide = t2.parts.iter().find(|p| p.id == "guide").unwrap();
                assert_eq!(guide.rotation_deg, [0.0, 0.0, 15.0]);
                assert_eq!(guide.position, Some([400.0, 400.0, 0.0]));
            }
        }
    }
}

/// Requirement 6 (D): at_difficulty(Normal) returns the table with only part_adjust
/// emptied and the layout unchanged.
#[test]
fn spec_resolution_at_difficulty_normal_is_base() {
    let t = resolution_table();
    let l = layout_plain();
    let (t2, l2) = t.at_difficulty(&l, Difficulty::Normal).unwrap();
    let mut expected = t.clone();
    expected.part_adjust.clear();
    assert_eq!(t2, expected);
    assert_eq!(l2, l);
}

/// Requirement 6 (D): `posts[7]` with a one-post layout is an error naming
/// `part_adjust[0].part` from adjusted_parts and at_difficulty.
#[test]
fn spec_resolution_post_index_out_of_range() {
    let t = parse_ok(&a1_with(&format!(
        "{}{}",
        op_part(),
        adjust("posts[7]", None, Some(&pos_line(130.0, 310.0, 0.0)))
    )));
    let l = layout_plain();
    assert_eq!(l.posts.len(), 1);
    assert_err_contains(
        t.adjusted_parts(&l, Difficulty::Hard),
        &["part_adjust[0].part"],
        "adjusted_parts",
    );
    assert_err_contains(
        t.at_difficulty(&l, Difficulty::Hard),
        &["part_adjust[0].part"],
        "at_difficulty",
    );
}

// ===================================================================== 7. check_adjustments

fn adj_check_table(adj: &str) -> TableManifest {
    parse_ok(&a1_with(&format!("{}{adj}", op_part())))
}

/// Requirement 7: the calibrated base passes on both layouts; variants inside the
/// playfield, clear of walls and posts and under the glass pass.
#[test]
fn spec_check_valid_variants_pass() {
    let g = calibrated_glass();
    let cab = cabinet();
    let base = adj_check_table("");
    base.check_adjustments(&layout_plain(), &cab, g).unwrap();
    base.check_adjustments(&layout_inner(), &cab, g).unwrap();
    let t = adj_check_table(&format!(
        "{}{}",
        adjust(
            "op",
            Some(&pos_line(310.0, 520.0, 0.0)),
            Some(&pos_line(290.0, 480.0, 0.0))
        ),
        adjust("posts[0]", Some(&pos_line(140.0, 320.0, 0.0)), None),
    ));
    for l in [layout_plain(), layout_inner()] {
        t.check_adjustments(&l, &cab, g).unwrap();
    }
}

/// Acceptance "an adjust variant that pierces a wall ... is rejected" (D.c): a hard / easy
/// variant whose disc crosses `walls[0]` fails naming "pierces", `walls[0]`, the
/// difficulty and the part.
#[test]
fn spec_check_pierces_wall() {
    let g = calibrated_glass();
    let cab = cabinet();
    let l = layout_inner();
    // Inner wall at x = 20; radius 5; centre 2 mm from the wall.
    let hard = adj_check_table(&adjust("op", None, Some(&pos_line(22.0, 500.0, 0.0))));
    assert_err_contains(
        hard.check_adjustments(&l, &cab, g),
        &["pierces", "walls[0]", "hard", "op"],
        "hard wall",
    );
    let easy = adj_check_table(&adjust("op", Some(&pos_line(22.0, 500.0, 0.0)), None));
    assert_err_contains(
        easy.check_adjustments(&l, &cab, g),
        &["pierces", "walls[0]", "easy", "op"],
        "easy wall",
    );
    // A layout post moved onto the wall pierces it too.
    let post = adj_check_table(&adjust("posts[0]", None, Some(&pos_line(23.0, 500.0, 0.0))));
    assert_err_contains(
        post.check_adjustments(&l, &cab, g),
        &["pierces", "walls[0]", "hard", "posts[0]"],
        "post wall",
    );
}

/// Acceptance "an adjust variant that pierces a wall ... is rejected", the brief's literal
/// case on the A.3 layout: centre 2 mm from the x = 0 wall with radius 5. That disc also
/// leaves the playfield (rule b runs before rule c), so either error is accepted; it must
/// name the difficulty and the part.
#[test]
fn spec_check_pierces_outer_wall_literal() {
    let g = calibrated_glass();
    let t = adj_check_table(&adjust("op", None, Some(&pos_line(2.0, 500.0, 0.0))));
    let m = err_of(t.check_adjustments(&layout_plain(), &cabinet(), g));
    assert!(m.contains("hard") && m.contains("op"), "{m}");
    assert!(
        (m.contains("pierces") && m.contains("walls[0]")) || m.contains("outside the playfield"),
        "{m}"
    );
}

/// Acceptance "an adjust variant that pierces ... is rejected" (D.c): a variant overlapping
/// the layout post at (120, 300) fails naming "pierces" and `posts[0]`.
#[test]
fn spec_check_pierces_post() {
    let g = calibrated_glass();
    // Centre distance 6 < 5 + 5.
    let t = adj_check_table(&adjust("op", None, Some(&pos_line(126.0, 300.0, 0.0))));
    assert_err_contains(
        t.check_adjustments(&layout_plain(), &cabinet(), g),
        &["pierces", "posts[0]", "hard"],
        "post overlap",
    );
}

/// Requirement 7 (D.b): a variant outside the playfield fails with "outside the playfield".
#[test]
fn spec_check_outside_playfield() {
    let g = calibrated_glass();
    for (x, y) in [
        (-10.0, 500.0),
        (300.0, 2000.0),
        (600.0, 500.0),
        (300.0, -10.0),
    ] {
        let t = adj_check_table(&adjust("op", None, Some(&pos_line(x, y, 0.0))));
        assert_err_contains(
            t.check_adjustments(&layout_plain(), &cabinet(), g),
            &["outside the playfield", "hard", "op"],
            &format!("({x}, {y})"),
        );
    }
}

/// Acceptance "an adjust variant that ... leaves the cabinet is rejected" (D.d): a post
/// variant whose top is above the glass fails with "cabinet" and "glass"; the same variant
/// at a lower z passes.
#[test]
fn spec_check_above_glass() {
    let g = calibrated_glass();
    let (_, h) = op_radius_height();
    let high_z = (f64::from(g) - h + 5.0) as f32;
    assert!(high_z > 0.0);
    let t = adj_check_table(&adjust("op", None, Some(&pos_line(300.0, 500.0, high_z))));
    assert_err_contains(
        t.check_adjustments(&layout_plain(), &cabinet(), g),
        &["cabinet", "glass", "hard", "op"],
        "above glass",
    );
    let low = adj_check_table(&adjust("op", None, Some(&pos_line(300.0, 500.0, 0.0))));
    low.check_adjustments(&layout_plain(), &cabinet(), g)
        .unwrap();
}

/// Requirement 7 (D.c "centre to segment distance < radius"): a disc touching but not
/// crossing a wall (distance = radius + 1 mm) passes.
#[test]
fn spec_check_touching_wall_passes() {
    let g = calibrated_glass();
    let (r, _) = op_radius_height();
    let x_inner = (20.0 + r + 1.0) as f32;
    let t = adj_check_table(&adjust("op", None, Some(&pos_line(x_inner, 500.0, 0.0))));
    t.check_adjustments(&layout_inner(), &cabinet(), g).unwrap();
    let x_outer = (r + 1.0) as f32;
    let t = adj_check_table(&adjust("op", Some(&pos_line(x_outer, 500.0, 0.0)), None));
    t.check_adjustments(&layout_plain(), &cabinet(), g).unwrap();
}

/// Requirement 7 (D "order Easy, Normal, Hard"): when both fail, Easy is reported.
#[test]
fn spec_check_easy_reported_before_hard() {
    let g = calibrated_glass();
    let t = adj_check_table(&adjust(
        "op",
        Some(&pos_line(22.0, 500.0, 0.0)),
        Some(&pos_line(-10.0, 500.0, 0.0)),
    ));
    let m = err_of(t.check_adjustments(&layout_inner(), &cabinet(), g));
    assert!(m.contains("easy") && m.contains("pierces"), "{m}");
    assert!(!m.contains("hard"), "{m}");
    assert!(!m.contains("outside the playfield"), "{m}");
}

/// Requirement 7: the error is deterministic (twice the same text).
#[test]
fn spec_check_error_deterministic() {
    let g = calibrated_glass();
    let t = adj_check_table(&adjust("op", None, Some(&pos_line(126.0, 300.0, 0.0))));
    let a = err_of(t.check_adjustments(&layout_plain(), &cabinet(), g));
    let b = err_of(t.check_adjustments(&layout_plain(), &cabinet(), g));
    assert_eq!(a, b);
}

/// Requirement 7 (D "posts[N] ... error naming part_adjust[i].part"): an out-of-range
/// post target fails check_adjustments too.
#[test]
fn spec_check_post_out_of_range() {
    let g = calibrated_glass();
    let t = adj_check_table(&adjust(
        "posts[7]",
        None,
        Some(&pos_line(130.0, 310.0, 0.0)),
    ));
    assert_err_contains(
        t.check_adjustments(&layout_plain(), &cabinet(), g),
        &["part_adjust[0].part"],
        "posts[7]",
    );
}

// ===================================================================== 8. properties

/// Independent oracle for a post variant at (x, y, z) on the inner-wall layout.
fn oracle_ok(x: f64, y: f64, z: f64, r: f64, h: f64, glass: f64) -> bool {
    let inside = x - r >= 0.0 && x + r <= PF_W && y - r >= 0.0 && y + r <= PF_L;
    let clear_walls = INNER_SEGMENTS
        .iter()
        .all(|(a, b)| seg_dist([x, y], *a, *b) >= r);
    let dp = ((x - LAYOUT_POST[0]).powi(2) + (y - LAYOUT_POST[1]).powi(2)).sqrt();
    let clear_post = dp >= r + LAYOUT_POST_R;
    let under = z + h <= glass;
    inside && clear_walls && clear_post && under
}

/// True when (x, y) sits within `eps` of a boundary of the oracle (strictness of the
/// boundary is the Implementer's choice, so those cases are skipped).
fn near_boundary(x: f64, y: f64, r: f64, eps: f64) -> bool {
    let edges = [x - r, PF_W - x - r, y - r, PF_L - y - r];
    let walls = INNER_SEGMENTS
        .iter()
        .map(|(a, b)| seg_dist([x, y], *a, *b) - r);
    let dp = ((x - LAYOUT_POST[0]).powi(2) + (y - LAYOUT_POST[1]).powi(2)).sqrt();
    edges
        .into_iter()
        .chain(walls)
        .chain(std::iter::once(dp - r - LAYOUT_POST_R))
        .any(|d| d.abs() < eps)
}

fn game_value_src(bpg: i64, mp: i64, bs: i64, eb: i64) -> String {
    let (a, b, c, d) = (
        bpg.to_string(),
        mp.to_string(),
        bs.to_string(),
        eb.to_string(),
    );
    game_src(
        &[
            ("balls_per_game", a.as_str()),
            ("max_players", b.as_str()),
            ("ball_save_default_ms", c.as_str()),
            ("extra_ball_value", d.as_str()),
        ],
        &[],
    )
}

/// A float rendered as TOML, including the non-finite spellings.
fn toml_float(v: f64) -> String {
    if v.is_nan() {
        "nan".into()
    } else if v.is_infinite() {
        if v > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{v:?}")
    }
}

fn float_strategy() -> impl Strategy<Value = f64> {
    prop_oneof![
        -2000.0f64..2000.0,
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
        Just(1e40),
        Just(0.0),
    ]
}

const FRAG_KEYS: [&str; 12] = [
    "balls_per_game",
    "trough_switches",
    "shooter_switch",
    "outlane_switches",
    "drain_switch",
    "serve_coil",
    "launch",
    "max_players",
    "ball_save_default_ms",
    "extra_ball_value",
    "modes",
    "bogus",
];

const FRAG_VALUES: [&str; 12] = [
    "3",
    "-1",
    "99999999999999999999",
    "\"trough_1\"",
    "\"ghost\"",
    "[\"trough_1\", \"trough_1\"]",
    "[\"s1\"]",
    "[]",
    "[\"arcade\", \"arcade\"]",
    "[\"nope\"]",
    "1.5",
    "{ x = 1 }",
];

const FRAG_TARGETS: [&str; 8] = [
    "op",
    "posts[0]",
    "posts[99999999999999999999]",
    "posts[-1]",
    "ghost",
    "posts[]",
    "",
    "walls[0]",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Requirement 8a: for random positions of a post variant, check_adjustments never
    /// panics and is Ok exactly when the disc is inside the playfield, at least its radius
    /// from every wall segment, clear of the layout post and under the glass.
    #[test]
    fn spec_prop_check_matches_oracle(
        x in -60.0f64..580.0,
        y in -60.0f64..1130.0,
        lift in prop_oneof![Just(0.0f64), 1.0f64..60.0],
        hard in any::<bool>(),
    ) {
        let g = f64::from(calibrated_glass());
        let (r, h) = op_radius_height();
        prop_assume!(!near_boundary(x, y, r, 0.01));
        // z = 0 keeps the part top far below the base max height; otherwise the top is at
        // least 1 mm above the glass (the glass check is strict-above per D).
        let z = if lift == 0.0 { 0.0 } else { g - h + lift };
        let (xf, yf, zf) = (x as f32, y as f32, z as f32);
        let body = pos_line(xf, yf, zf);
        let adj = if hard { adjust("op", None, Some(&body)) } else { adjust("op", Some(&body), None) };
        let t = adj_check_table(&adj);
        let got = t.check_adjustments(&layout_inner(), &cabinet(), g as f32);
        let want = oracle_ok(f64::from(xf), f64::from(yf), f64::from(zf), r, h, g);
        prop_assert_eq!(got.is_ok(), want, "({}, {}, {}) -> {:?}", xf, yf, zf, got);
        if let Err(e) = got {
            let m = e.to_string();
            prop_assert!(m.contains(if hard { "hard" } else { "easy" }), "{}", m);
        }
    }

    /// Requirement 8b: at_difficulty(Normal) of any generated valid table equals the base
    /// with part_adjust emptied, and the layout is unchanged.
    #[test]
    fn spec_prop_at_difficulty_normal_is_base(
        ex in 40.0f32..480.0, ey in 400.0f32..1000.0,
        hx in 40.0f32..480.0, hy in 400.0f32..1000.0,
        rot in -180.0f32..180.0,
        dia in 2.0f32..30.0,
        with_easy in any::<bool>(),
        with_post in any::<bool>(),
    ) {
        let easy = with_easy.then(|| pos_line(ex, ey, 0.0));
        let hard = format!("{}\nrotation_deg = [0.0, 0.0, {rot:?}]\noverrides = {{ diameter = {dia:?} }}", pos_line(hx, hy, 0.0));
        let mut adj = adjust("op", easy.as_deref(), Some(&hard));
        if with_post {
            adj.push_str(&adjust("posts[0]", Some(&pos_line(ex, ey, 0.0)), None));
        }
        let t = adj_check_table(&adj);
        let l = layout_plain();
        let (t2, l2) = t.at_difficulty(&l, Difficulty::Normal).unwrap();
        let mut expected = t.clone();
        expected.part_adjust.clear();
        prop_assert_eq!(t2, expected);
        prop_assert_eq!(l2, l.clone());
        prop_assert_eq!(t.adjusted_parts(&l, Difficulty::Normal).unwrap(), t.all_parts(&l).unwrap());
    }

    /// Requirement 8c: for random `[game]` values in and out of range, parse is Ok exactly
    /// for balls_per_game 1..=10, max_players 1..=4, ball_save_default_ms 0..=60000 and
    /// extra_ball_value 0..=1e9.
    #[test]
    fn spec_prop_game_ranges(
        bpg in -3i64..16,
        mp in -3i64..9,
        bs in prop_oneof![-5i64..5, 59_990i64..60_010, 0i64..200_000],
        eb in prop_oneof![-5i64..5, 999_999_990i64..1_000_000_010, 0i64..5_000_000_000],
    ) {
        let r = parse(&game_value_src(bpg, mp, bs, eb));
        let want = (1..=10).contains(&bpg)
            && (1..=4).contains(&mp)
            && (0..=60_000).contains(&bs)
            && (0..=1_000_000_000).contains(&eb);
        prop_assert_eq!(r.is_ok(), want, "{} {} {} {} -> {:?}", bpg, mp, bs, eb, r.as_ref().err());
        if let Ok(t) = r {
            let g = game_of(&t);
            prop_assert_eq!(i64::from(g.balls_per_game), bpg);
            prop_assert_eq!(i64::from(g.max_players), mp);
            prop_assert_eq!(i64::from(g.ball_save_default_ms), bs);
            prop_assert_eq!(i64::from(g.extra_ball_value), eb);
        }
    }

    /// Requirement 8d / R11: bounded random bytes never panic the table parser.
    #[test]
    fn spec_prop_random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let text = String::from_utf8_lossy(&bytes);
        let _ = TableManifest::from_toml_str(&text);
        let with_game = format!("{}\n[game]\n{text}", minimal_table(DEVICES));
        let _ = TableManifest::from_toml_str(&with_game);
    }

    /// Requirement 8d / R11: text built from `[game]` / `[[part_adjust]]` fragments with
    /// random values never panics the parser, the serialiser or the layout-aware methods.
    #[test]
    fn spec_prop_random_fragments_never_panic(
        game_kv in proptest::collection::vec((0usize..FRAG_KEYS.len(), 0usize..FRAG_VALUES.len()), 0..8),
        with_game in any::<bool>(),
        adjs in proptest::collection::vec(
            (0usize..FRAG_TARGETS.len(), float_strategy(), float_strategy(), float_strategy(), 0u8..6),
            0..4,
        ),
    ) {
        let mut extra = op_part();
        extra.push_str(DEVICES);
        if with_game {
            extra.push_str("[game]\n");
            extra.push_str(&game_body(&[], &[]));
            extra.push('\n');
        }
        for (k, v) in &game_kv {
            if with_game {
                extra.push_str(&format!("{} = {}\n", FRAG_KEYS[*k], FRAG_VALUES[*v]));
            }
        }
        extra.push('\n');
        for (ti, a, b, c, shape) in &adjs {
            let p = format!("position = [{}, {}, {}]", toml_float(*a), toml_float(*b), toml_float(*c));
            let body = match shape {
                0 => p,
                1 => format!("rotation_deg = [{}, 0.0, {}]", toml_float(*a), toml_float(*b)),
                2 => format!("overrides = {{ diameter = {} }}", toml_float(*c)),
                3 => format!("{p}\noverrides = {{ height = {} }}", toml_float(*a)),
                4 => String::new(),
                _ => format!("{p}\noverrides = {{ ring_size = \"ring_19\" }}"),
            };
            let (easy, hard) = if a.is_sign_negative() { (Some(body.as_str()), None) } else { (None, Some(body.as_str())) };
            extra.push_str(&adjust(FRAG_TARGETS[*ti], easy, hard));
        }
        let src = a1_with(&extra);
        if let Ok(t) = TableManifest::from_toml_str(&src) {
            let _ = t.to_toml_string();
            let l = layout_plain();
            for d in Difficulty::ALL {
                let _ = t.adjusted_parts(&l, d);
                let _ = t.at_difficulty(&l, d);
            }
            let _ = t.check_adjustments(&l, &cabinet(), 110.0);
            if let Some(g) = &t.game {
                let _ = g.supported_modes();
                let _ = g.validate(&t);
            }
        }
    }
}
