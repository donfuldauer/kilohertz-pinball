//! Independent spec tests for #564 (KP-259): score lamps, segment display
//! technologies and customisable score devices. GPU-free (R5): the scene
//! parser (bounds, wrong kinds, unknown keys, bounded random bytes), the
//! score display model's instrument cells (lamp lighting, comma / period dot
//! bits, reel timing) and the authoring reference's examples.
//!
//! Written from the issue's contract alone (black box): every assertion
//! names the contract clause it checks (A: scene schema, C: lamps,
//! D: segment dots, E: reel timing, R11: untrusted tables). The new device
//! variant is never named in code (`format!("{:?}", kind)` is compared
//! instead), so this file also compiles on the base commit.

use pin_core::SceneId;
use pin_render::displays::*;
use proptest::prelude::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The layer box used by every device in this file (top-left x, y, size w, h).
const BOX: &str = "x = 0.05\ny = 0.05\nw = 0.9\nh = 0.9";

/// A scene from raw layer tables (`[[layers]]` headers included by the caller).
fn scene(layers: &str) -> Result<Scene, SceneError> {
    Scene::from_toml_str(&format!(
        "schema_version = 1\nbackground = \"#000000\"\n{layers}"
    ))
}

/// One layer of `kind` with the standard box and `extra` keys.
fn dev(kind: &str, extra: &str) -> String {
    format!("[[layers]]\nkind = \"{kind}\"\n{BOX}\n{extra}\n")
}

/// `lamps = [ ... ]` inline array of lamp tables.
fn lamps_inline(lamps: &[(f64, f64, u64)]) -> String {
    let items: Vec<String> = lamps
        .iter()
        .map(|(x, y, v)| format!("{{ x = {x:?}, y = {y:?}, value = {v} }}"))
        .collect();
    format!("lamps = [{}]", items.join(", "))
}

/// One minimal lamp table text with extra keys.
fn lamp_with(extra: &str) -> String {
    if extra.is_empty() {
        "lamps = [{ x = 0.5, y = 0.5, value = 10 }]".to_string()
    } else {
        format!("lamps = [{{ x = 0.5, y = 0.5, value = 10, {extra} }}]")
    }
}

/// A valid score_lamps layer with `extra` layer keys.
fn lamps_layer(extra: &str) -> String {
    dev("score_lamps", &format!("{}\n{extra}", lamp_with("")))
}

#[track_caller]
fn accept(src: &str) {
    if let Err(e) = scene(src) {
        panic!("expected the scene to load, got {e:?}\n---\n{src}");
    }
}

#[track_caller]
fn reject(src: &str) {
    if scene(src).is_ok() {
        panic!("expected a load error\n---\n{src}");
    }
}

/// The five score device kinds (contract A).
const DEVICE_KINDS: [&str; 5] = [
    "tally",
    "reels",
    "seven_segment",
    "alphanumeric",
    "score_lamps",
];

/// A minimal valid layer of `kind` (score_lamps needs its lamps) plus `extra`.
fn minimal(kind: &str, extra: &str) -> String {
    match kind {
        "score_lamps" => lamps_layer(extra),
        "rect" => format!("[[layers]]\nkind = \"rect\"\n{BOX}\ncolor = \"#ffffff\"\n{extra}\n"),
        "text" => {
            format!("[[layers]]\nkind = \"text\"\ntext = \"HI\"\nx = 0.5\ny = 0.5\n{extra}\n")
        }
        _ => dev(kind, &format!("digits = 6\n{extra}")),
    }
}

fn lcd_model(scene_src: &str) -> ScoreDisplayModel {
    let scene = scene(scene_src).unwrap_or_else(|e| panic!("scene loads: {e:?}\n{scene_src}"));
    let mut lib = SceneLibrary::new();
    lib.insert(SceneId(0), SCORE_SCENE, scene);
    ScoreDisplayModel::new(
        ScoreDisplayConfig::Lcd(LcdSpec::new(1920, 1080).unwrap()),
        lib,
    )
}

/// One composed instrument cell, copied out (never constructed by literal).
#[derive(Clone, Debug, PartialEq)]
struct Cell {
    kind: String,
    value: u16,
    previous: u8,
    phase: f32,
}

/// Every item of the composed LCD list; `None` for a non-instrument item.
fn items(m: &ScoreDisplayModel, t: u64) -> Vec<Option<Cell>> {
    let DisplayContent::Lcd(list) = m.compose(t) else {
        panic!("expected LCD content")
    };
    list.items
        .iter()
        .map(|it| match it {
            LcdItem::Instrument { cell, .. } => Some(Cell {
                kind: format!("{:?}", cell.kind),
                value: cell.value,
                previous: cell.previous,
                phase: cell.phase,
            }),
            _ => None,
        })
        .collect()
}

/// The instrument cells only.
fn cells(m: &ScoreDisplayModel, t: u64) -> Vec<Cell> {
    items(m, t).into_iter().flatten().collect()
}

fn digit_at(s: u64, k: u32) -> u64 {
    (s / 10u64.pow(k)) % 10
}

/// Contract C: lamp m x 10^k is lit iff the decimal digit of s at decade k equals m.
fn expected_lit(score: i64, lamps: &[(u64, u32)]) -> Vec<bool> {
    let s = score.max(0) as u64;
    lamps.iter().map(|&(m, k)| digit_at(s, k) == m).collect()
}

/// The standard lamp layout of TESTS REQUIRED 1c: one row of 1-9 per decade
/// 10^0..10^5, then one extra "100,000" lamp. Returns the layer source and
/// the (m, k) of each lamp in declaration order.
fn decade_rows_layout(extra: &str) -> (String, Vec<(u64, u32)>) {
    let mut lamps = Vec::new();
    let mut mk = Vec::new();
    for k in 0..6u32 {
        for m in 1..=9u64 {
            let x = (m as f64 - 0.5) / 9.0;
            let y = (5.5 - f64::from(k)) / 7.0;
            lamps.push((x, y, m * 10u64.pow(k)));
            mk.push((m, k));
        }
    }
    lamps.push((0.5, 6.5 / 7.0, 100_000));
    mk.push((1, 5));
    (
        dev("score_lamps", &format!("{}\n{extra}", lamps_inline(&lamps))),
        mk,
    )
}

fn lit_of(cells: &[Cell]) -> Vec<bool> {
    cells
        .iter()
        .map(|c| {
            assert_eq!(c.kind, "ScoreLamps", "contract C: cell kind");
            assert!(
                c.value <= 1,
                "contract C: lamp cell value is 0 or 1 ({c:?})"
            );
            c.value == 1
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// 1a. Parser: accept / reject at every bound (contract A, R11)
// ---------------------------------------------------------------------------------------

/// A / R11: `technology` accepts exactly the four presets on both segment kinds.
#[test]
fn technology_presets_accepted_and_others_rejected() {
    for kind in ["seven_segment", "alphanumeric"] {
        for t in ["led_red", "plasma_orange", "vfd_blue_green", "vfd_green"] {
            accept(&minimal(kind, &format!("technology = \"{t}\"")));
        }
        for t in [
            "led",
            "LED_RED",
            "",
            "vfd",
            "plasma",
            "led_red ",
            "vfd-green",
        ] {
            reject(&minimal(kind, &format!("technology = \"{t}\"")));
        }
        reject(&minimal(kind, "technology = 1"));
        reject(&minimal(kind, "technology = [\"led_red\"]"));
    }
}

/// A / R11: `ghosting` 0.0..=0.5, finite only.
#[test]
fn ghosting_bounds() {
    for kind in ["seven_segment", "alphanumeric"] {
        for v in ["0.0", "0.5", "0.065", "0.25"] {
            accept(&minimal(kind, &format!("ghosting = {v}")));
        }
        for v in [
            "-0.01", "0.51", "1.0", "nan", "inf", "-inf", "\"NaN\"", "\"0.1\"", "-0.0001",
        ] {
            reject(&minimal(kind, &format!("ghosting = {v}")));
        }
    }
}

/// A / R11: `glow` 0.0..=1.0 on segment devices and score lamps, finite only.
#[test]
fn glow_bounds() {
    for kind in ["seven_segment", "alphanumeric", "score_lamps"] {
        for v in ["0.0", "1.0", "0.35", "0.55"] {
            accept(&minimal(kind, &format!("glow = {v}")));
        }
        for v in ["1.01", "-0.1", "nan", "inf", "\"0.5\"", "true"] {
            reject(&minimal(kind, &format!("glow = {v}")));
        }
    }
}

/// A / R11: `comma_every` is 0 or 2..=6.
#[test]
fn comma_every_bounds() {
    for kind in ["seven_segment", "alphanumeric"] {
        for v in [0, 2, 3, 4, 5, 6] {
            accept(&minimal(kind, &format!("comma_every = {v}")));
        }
        for v in ["1", "7", "-1", "100", "3.0", "\"3\""] {
            reject(&minimal(kind, &format!("comma_every = {v}")));
        }
    }
}

/// A / R11: `period_after` is 0..=digits-1 for every digit count.
#[test]
fn period_after_bounds() {
    for kind in ["seven_segment", "alphanumeric"] {
        for digits in [1u32, 2, 6, 12, 24] {
            let src = |p: i64| dev(kind, &format!("digits = {digits}\nperiod_after = {p}"));
            accept(&src(0));
            accept(&src(i64::from(digits) - 1));
            reject(&src(i64::from(digits)));
            reject(&src(i64::from(digits) + 5));
            reject(&src(-1));
        }
    }
}

/// A / R11: tally `values_per_division` is one of 1, 2, 5.
#[test]
fn values_per_division_bounds() {
    for v in [1, 2, 5] {
        accept(&minimal("tally", &format!("values_per_division = {v}")));
    }
    for v in ["0", "3", "4", "10", "-1", "6", "2.0", "\"2\""] {
        reject(&minimal("tally", &format!("values_per_division = {v}")));
    }
}

/// A / R11: reels `advance_ms` is 40..=1000.
#[test]
fn advance_ms_bounds() {
    for v in [40, 41, 145, 999, 1000] {
        accept(&minimal("reels", &format!("advance_ms = {v}")));
    }
    for v in [
        "39",
        "1001",
        "0",
        "-145",
        "145.0",
        "\"145\"",
        "99999999999999",
    ] {
        reject(&minimal("reels", &format!("advance_ms = {v}")));
    }
}

/// A / R11: reels `number_font` is "5x7" or "8x16".
#[test]
fn number_font_values() {
    for v in ["5x7", "8x16"] {
        accept(&minimal("reels", &format!("number_font = \"{v}\"")));
    }
    for v in ["\"8x8\"", "\"\"", "\"5X7\"", "\"../fonts/x.png\"", "57"] {
        reject(&minimal("reels", &format!("number_font = {v}")));
    }
}

/// A / R11: lamps count 1..=128.
#[test]
fn lamp_count_bounds() {
    let n_lamps = |n: usize| {
        let lamps: Vec<_> = (0..n)
            .map(|i| {
                (
                    (i % 16) as f64 / 15.0,
                    (i / 16) as f64 / 8.0,
                    1 + (i as u64 % 9),
                )
            })
            .collect();
        dev("score_lamps", &lamps_inline(&lamps))
    };
    accept(&n_lamps(1));
    accept(&n_lamps(2));
    accept(&n_lamps(127));
    accept(&n_lamps(128));
    reject(&n_lamps(0));
    reject(&n_lamps(129));
    // Missing `lamps` entirely.
    reject(&dev("score_lamps", ""));
    reject(&dev("score_lamps", "color = \"#ffffff\""));
    // Wrong shapes.
    reject(&dev("score_lamps", "lamps = 3"));
    reject(&dev("score_lamps", "lamps = [1, 2]"));
    reject(&dev("score_lamps", "lamps = \"10\""));
    reject(&dev(
        "score_lamps",
        "lamps = { x = 0.5, y = 0.5, value = 1 }",
    ));
}

/// A / R11: lamp `value` = m x 10^k with m 1..=9 and k 0..=12.
#[test]
fn lamp_value_bounds() {
    let src = |v: &str| {
        dev(
            "score_lamps",
            &format!("lamps = [{{ x = 0.5, y = 0.5, value = {v} }}]"),
        )
    };
    let mut good: Vec<String> = Vec::new();
    for k in 0..=12u32 {
        for m in 1..=9u64 {
            good.push((m * 10u64.pow(k)).to_string());
        }
    }
    good.push("9_000_000_000_000".into());
    for v in &good {
        accept(&src(v));
    }
    for v in [
        "0",
        "11",
        "12",
        "99",
        "101",
        "110",
        "10_000_000_000_000",
        "20_000_000_000_000",
        "-1",
        "-10",
        "9223372036854775807",
        "-9223372036854775808",
        "10.0",
        "\"10\"",
        "nan",
    ] {
        reject(&src(v));
    }
}

/// A / R11: lamp `radius` 0.005..=0.25.
#[test]
fn lamp_radius_bounds() {
    for v in ["0.005", "0.25", "0.04", "0.1"] {
        accept(&dev("score_lamps", &lamp_with(&format!("radius = {v}"))));
    }
    for v in ["0.004", "0.26", "0.0", "-0.04", "nan", "inf", "\"0.04\""] {
        reject(&dev("score_lamps", &lamp_with(&format!("radius = {v}"))));
    }
}

/// A / R11: lamp centre `x`, `y` in 0.0..=1.0; both required.
#[test]
fn lamp_position_bounds() {
    for (x, y) in [
        ("0.0", "0.0"),
        ("1.0", "1.0"),
        ("0.0", "1.0"),
        ("0.5", "0.25"),
    ] {
        accept(&dev(
            "score_lamps",
            &format!("lamps = [{{ x = {x}, y = {y}, value = 1 }}]"),
        ));
    }
    for (x, y) in [
        ("-0.1", "0.5"),
        ("1.1", "0.5"),
        ("0.5", "-0.1"),
        ("0.5", "1.1"),
        ("nan", "0.5"),
        ("0.5", "inf"),
        ("\"0.5\"", "0.5"),
    ] {
        reject(&dev(
            "score_lamps",
            &format!("lamps = [{{ x = {x}, y = {y}, value = 1 }}]"),
        ));
    }
    // Each of x, y, value is required.
    reject(&dev("score_lamps", "lamps = [{ y = 0.5, value = 1 }]"));
    reject(&dev("score_lamps", "lamps = [{ x = 0.5, value = 1 }]"));
    reject(&dev("score_lamps", "lamps = [{ x = 0.5, y = 0.5 }]"));
}

/// A / R11: lamp `label` 1..=12 printable ASCII characters.
#[test]
fn lamp_label_bounds() {
    for v in ["1", "100,000", "ABCDEFGHIJKL", "x 10 ~!"] {
        accept(&dev("score_lamps", &lamp_with(&format!("label = {v:?}"))));
    }
    for v in [
        "\"\"",
        "\"ABCDEFGHIJKLM\"",
        "\"100\u{20ac}\"",
        "\"\u{e9}\"",
        "\"a\\u0007b\"",
        "\"a\\tb\"",
        "\"a\\nb\"",
        "\"\\u007f\"",
        "10",
    ] {
        reject(&dev("score_lamps", &lamp_with(&format!("label = {v}"))));
    }
}

/// A / R11: unknown keys are errors at the layer and at the lamp level.
#[test]
fn unknown_keys_rejected() {
    for kind in DEVICE_KINDS {
        reject(&minimal(kind, "bogus = 1"));
        reject(&minimal(kind, "Technology = \"led_red\""));
    }
    reject(&dev("score_lamps", &lamp_with("bogus = 1")));
    reject(&dev("score_lamps", &lamp_with("color = \"#ffffff\"")));
    reject(&dev("score_lamps", &lamp_with("glow = 0.5")));
    reject(&dev("score_lamps", &lamp_with("digits = 1")));
    // The array-of-tables spelling is the same data: valid and invalid alike.
    accept(&format!(
        "[[layers]]\nkind = \"score_lamps\"\n{BOX}\n[[layers.lamps]]\nx = 0.5\ny = 0.5\nvalue = 100\nlabel = \"100\"\n"
    ));
    reject(&format!(
        "[[layers]]\nkind = \"score_lamps\"\n{BOX}\n[[layers.lamps]]\nx = 0.5\ny = 0.5\nvalue = 100\nextra = 1\n"
    ));
}

/// A: `digits` is not valid for score_lamps; `text` there is only a score source.
#[test]
fn score_lamps_digits_and_text() {
    for d in [1, 6, 24] {
        reject(&lamps_layer(&format!("digits = {d}")));
    }
    accept(&lamps_layer("text = \"{score}\""));
    accept(&lamps_layer("text = \"{persist:ball}\""));
    for t in [
        "hello",
        "{score} pts",
        "",
        "{ball}",
        "{persist:}",
        "{score}{score}",
    ] {
        reject(&lamps_layer(&format!("text = {t:?}")));
    }
}

/// A: every colour of a score device is "#rrggbb".
#[test]
fn colour_fields_hex_only() {
    let fields: [(&str, &str); 10] = [
        ("tally", "face_color"),
        ("tally", "print_color"),
        ("tally", "pointer_color"),
        ("reels", "face_color"),
        ("reels", "number_color"),
        ("reels", "bezel_color"),
        ("score_lamps", "unlit_color"),
        ("score_lamps", "print_color"),
        ("score_lamps", "color"),
        ("seven_segment", "color"),
    ];
    for (kind, f) in fields {
        accept(&minimal(kind, &format!("{f} = \"#1a2B3c\"")));
        for v in [
            "\"#ff00\"",
            "\"ff0000\"",
            "\"#gg0000\"",
            "\"#ff00000\"",
            "\"\"",
            "\"red\"",
            "123",
            "[255, 0, 0]",
        ] {
            reject(&minimal(kind, &format!("{f} = {v}")));
        }
    }
}

/// A: a new field given to a kind it does not belong to is a load error (matrix
/// over every device kind and the DMD-era rect / text kinds).
#[test]
fn field_kind_matrix() {
    let fields: [(&str, &str, &[&str]); 14] = [
        ("face_color", "\"#102030\"", &["tally", "reels"]),
        ("print_color", "\"#102030\"", &["tally", "score_lamps"]),
        ("pointer_color", "\"#102030\"", &["tally"]),
        ("values_per_division", "2", &["tally"]),
        ("number_color", "\"#102030\"", &["reels"]),
        ("bezel_color", "\"#102030\"", &["reels"]),
        ("number_font", "\"8x16\"", &["reels"]),
        ("advance_ms", "200", &["reels"]),
        (
            "technology",
            "\"vfd_green\"",
            &["seven_segment", "alphanumeric"],
        ),
        ("ghosting", "0.1", &["seven_segment", "alphanumeric"]),
        ("comma_every", "3", &["seven_segment", "alphanumeric"]),
        ("period_after", "1", &["seven_segment", "alphanumeric"]),
        (
            "glow",
            "0.4",
            &["seven_segment", "alphanumeric", "score_lamps"],
        ),
        ("unlit_color", "\"#102030\"", &["score_lamps"]),
    ];
    let kinds = [
        "tally",
        "reels",
        "seven_segment",
        "alphanumeric",
        "score_lamps",
        "rect",
        "text",
    ];
    for (field, value, owners) in fields {
        for kind in kinds {
            let src = minimal(kind, &format!("{field} = {value}"));
            if owners.contains(&kind) {
                accept(&src);
            } else {
                reject(&src);
            }
        }
    }
    // `lamps` belongs to score_lamps only.
    for kind in [
        "tally",
        "reels",
        "seven_segment",
        "alphanumeric",
        "rect",
        "text",
    ] {
        reject(&minimal(kind, &lamp_with("")));
    }
}

/// A: all new optional fields together are accepted on their own kind.
#[test]
fn every_field_together_loads() {
    accept(&minimal(
        "tally",
        "color = \"#202020\"\nface_color = \"#f0e0c0\"\nprint_color = \"#101010\"\npointer_color = \"#c02020\"\nvalues_per_division = 5\ntext = \"{score}\"",
    ));
    accept(&minimal(
        "reels",
        "color = \"#fff1cd\"\nface_color = \"#f0f0f0\"\nnumber_color = \"#000000\"\nbezel_color = \"#303030\"\nnumber_font = \"8x16\"\nadvance_ms = 300\ntext = \"{persist:ball}\"",
    ));
    for kind in ["seven_segment", "alphanumeric"] {
        accept(&minimal(
            kind,
            "technology = \"vfd_green\"\ncolor = \"#5fffd7\"\nghosting = 0.2\nglow = 0.9\ncomma_every = 3\nperiod_after = 2",
        ));
    }
    accept(&format!(
        "[[layers]]\nkind = \"score_lamps\"\n{BOX}\ncolor = \"#ffd678\"\nunlit_color = \"#3a2c18\"\nprint_color = \"#101010\"\nglow = 0.0\ntext = \"{{score}}\"\nlamps = [{{ x = 0.0, y = 0.0, value = 100000, radius = 0.25, label = \"100,000\" }}, {{ x = 1.0, y = 1.0, value = 100000 }}, {{ x = 1.0, y = 1.0, value = 100000 }}]\n"
    ));
}

/// A: the pre-existing scene limits still reject (file size, layer count, text length).
#[test]
fn pre_existing_limits_still_reject() {
    // 65 score_lamps layers.
    let many: String = (0..65).map(|_| lamps_layer("")).collect();
    reject(&many);
    let ok: String = (0..64).map(|_| lamps_layer("")).collect();
    accept(&ok);
    // Text longer than 256 characters on an alphanumeric device.
    reject(&minimal(
        "alphanumeric",
        &format!("text = \"{}\"", "A".repeat(257)),
    ));
    // 70 KiB file through both entry points.
    let mut big = format!("schema_version = 1\n{}", lamps_layer(""));
    while big.len() < 70 * 1024 {
        big.push_str("# padding padding padding padding padding padding padding\n");
    }
    assert!(Scene::from_bytes(big.as_bytes()).is_err());
    assert!(Scene::from_toml_str(&big).is_err());
}

/// A: wrong types for new fields are errors, never panics.
#[test]
fn wrong_types_rejected() {
    for (kind, kv) in [
        ("tally", "values_per_division = \"2\""),
        ("tally", "face_color = 0xff0000"),
        ("reels", "advance_ms = \"145\""),
        ("reels", "advance_ms = true"),
        ("reels", "number_font = 8"),
        ("seven_segment", "ghosting = \"0.1\""),
        ("seven_segment", "comma_every = \"3\""),
        ("seven_segment", "period_after = 1.5"),
        ("alphanumeric", "technology = { name = \"led_red\" }"),
        ("score_lamps", "glow = \"0.5\""),
        ("score_lamps", "unlit_color = 5"),
    ] {
        reject(&minimal(kind, kv));
    }
    reject(&dev(
        "score_lamps",
        "lamps = [{ x = \"0.5\", y = 0.5, value = 1 }]",
    ));
    reject(&dev(
        "score_lamps",
        "lamps = [{ x = 0.5, y = 0.5, value = 1, radius = \"big\" }]",
    ));
    reject(&dev(
        "score_lamps",
        "lamps = [{ x = 0.5, y = 0.5, value = 1, label = 7 }]",
    ));
}

/// A (backward compatible): every existing table display scene still parses unchanged.
#[test]
fn existing_table_scenes_still_parse() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    let mut stack = vec![root];
    let mut n = 0;
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "toml")
                && p.parent()
                    .and_then(|d| d.file_name())
                    .is_some_and(|d| d == "display")
                && p.file_name()
                    .and_then(|f| f.to_str())
                    .is_some_and(|f| f.starts_with("scene_"))
            {
                let bytes = std::fs::read(&p).unwrap();
                Scene::from_bytes(&bytes)
                    .unwrap_or_else(|e| panic!("{} no longer loads: {e:?}", p.display()));
                n += 1;
            }
        }
    }
    assert!(n >= 10, "found only {n} table scenes");
}

// ---------------------------------------------------------------------------------------
// 1b. Bounded random bytes (R11)
// ---------------------------------------------------------------------------------------

/// Valid seeds of every device kind for the mutation runs.
fn seeds() -> Vec<String> {
    let (lamps, _) = decade_rows_layout("color = \"#ffd678\"\nglow = 0.5");
    vec![
        format!("schema_version = 1\n{lamps}"),
        format!(
            "schema_version = 1\n{}",
            minimal(
                "seven_segment",
                "technology = \"vfd_green\"\nghosting = 0.2\nglow = 0.5\ncomma_every = 3\nperiod_after = 2"
            )
        ),
        format!(
            "schema_version = 1\n{}",
            minimal(
                "alphanumeric",
                "technology = \"plasma_orange\"\ntext = \"HELLO 123\""
            )
        ),
        format!(
            "schema_version = 1\n{}",
            minimal(
                "reels",
                "face_color = \"#ffffff\"\nnumber_color = \"#000000\"\nbezel_color = \"#303030\"\nnumber_font = \"8x16\"\nadvance_ms = 200"
            )
        ),
        format!(
            "schema_version = 1\n{}",
            minimal(
                "tally",
                "face_color = \"#ffffff\"\nprint_color = \"#000000\"\npointer_color = \"#ff0000\"\nvalues_per_division = 2"
            )
        ),
    ]
}

/// Random values that probe ranges and types: huge and negative integers,
/// NaN / inf, long strings, wrong types.
fn wild_value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|v| v.to_string()),
        any::<f64>().prop_map(|v| format!("{v:?}")),
        Just("nan".to_string()),
        Just("-inf".to_string()),
        Just("inf".to_string()),
        "[ -~]{0,300}".prop_map(|s| format!("{s:?}")),
        Just("\"#ffffff\"".to_string()),
        Just("[]".to_string()),
        Just("{}".to_string()),
        Just("true".to_string()),
        (0u32..300).prop_map(|n| format!("\"{}\"", "9".repeat(n as usize))),
    ]
}

const FIELDS: [&str; 20] = [
    "technology",
    "ghosting",
    "glow",
    "comma_every",
    "period_after",
    "values_per_division",
    "advance_ms",
    "number_font",
    "face_color",
    "print_color",
    "pointer_color",
    "number_color",
    "bezel_color",
    "unlit_color",
    "digits",
    "color",
    "text",
    "lamps",
    "radius",
    "label",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// R11: arbitrary bytes never panic either entry point.
    #[test]
    fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Scene::from_bytes(&bytes);
        let _ = Scene::from_toml_str(&String::from_utf8_lossy(&bytes));
    }

    /// R11: byte mutations of valid new-device scenes never panic.
    #[test]
    fn mutated_scenes_never_panic(
        seed in 0usize..5,
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..12),
    ) {
        let mut bytes = seeds()[seed].clone().into_bytes();
        for (at, b, op) in edits {
            if bytes.is_empty() {
                bytes.push(b);
                continue;
            }
            let i = at.index(bytes.len());
            match op {
                0 => bytes[i] = b,
                1 => bytes.insert(i, b),
                _ => {
                    bytes.remove(i);
                }
            }
        }
        let _ = Scene::from_bytes(&bytes);
        let _ = Scene::from_toml_str(&String::from_utf8_lossy(&bytes));
    }

    /// R11 / A: random field values on every kind (and inside a lamp) never panic,
    /// and an out-of-range number on a bounded field is never accepted silently as
    /// a NaN / infinite.
    #[test]
    fn random_field_values_never_panic(
        kind in 0usize..5,
        field in 0usize..FIELDS.len(),
        value in wild_value(),
        in_lamp in any::<bool>(),
    ) {
        let kind = DEVICE_KINDS[kind];
        let kv = format!("{} = {}", FIELDS[field], value);
        let src = if in_lamp && kind == "score_lamps" {
            dev("score_lamps", &lamp_with(&kv))
        } else {
            minimal(kind, &kv)
        };
        let full = format!("schema_version = 1\n{src}");
        let _ = Scene::from_bytes(full.as_bytes());
        let r = Scene::from_toml_str(&full);
        if ["nan", "inf", "-inf"].contains(&value.as_str()) {
            prop_assert!(r.is_err(), "non-finite {} accepted", FIELDS[field]);
        }
    }
}

/// R11: lamp count and file size stress (130 lamps; a 70 KiB file).
#[test]
fn lamp_count_and_size_stress() {
    let lamps: Vec<_> = (0..130)
        .map(|i| {
            (
                (i % 13) as f64 / 12.0,
                (i / 13) as f64 / 10.0,
                9_000_000_000_000u64,
            )
        })
        .collect();
    let src = format!(
        "schema_version = 1\n{}",
        dev("score_lamps", &lamps_inline(&lamps))
    );
    assert!(Scene::from_toml_str(&src).is_err(), "130 lamps rejected");
    assert!(Scene::from_bytes(src.as_bytes()).is_err());
    // A 70 KiB scene made of lamp tables only.
    let mut big = format!("schema_version = 1\n[[layers]]\nkind = \"score_lamps\"\n{BOX}\n");
    while big.len() < 70 * 1024 {
        big.push_str("[[layers.lamps]]\nx = 0.5\ny = 0.5\nvalue = 1000\nlabel = \"1,000\"\n");
    }
    assert!(Scene::from_toml_str(&big).is_err());
    assert!(Scene::from_bytes(big.as_bytes()).is_err());
}

// ---------------------------------------------------------------------------------------
// 1c. Lamp lighting through the model (contract C)
// ---------------------------------------------------------------------------------------

/// C: a score sweep lights exactly the lamps of its digit decomposition (one
/// item per lamp, in declaration order), rolling over above the top decade.
#[test]
fn lamps_light_the_digit_decomposition() {
    let (layer, mk) = decade_rows_layout("");
    for score in [
        0i64,
        1,
        9,
        10,
        4050,
        407_350,
        999_999,
        100_000,
        1_000_000,
        1_407_350,
        -1,
        -407_350,
        i64::MAX,
        i64::MIN,
    ] {
        let mut m = lcd_model(&layer);
        m.set_score_at(0, score, 100);
        let all = items(&m, 100);
        assert_eq!(all.len(), mk.len(), "score {score}: one item per lamp");
        assert!(all.iter().all(Option::is_some), "only instrument items");
        let got = lit_of(&cells(&m, 100));
        let want = expected_lit(score, &mk);
        assert_eq!(got, want, "score {score}");
        // The extra "100,000" lamp (last) agrees with the 1 x 10^5 row lamp.
        assert_eq!(got[mk.len() - 1], got[5 * 9], "score {score}");
    }
    // Spot checks written out by hand.
    let mut m = lcd_model(&layer);
    m.set_score_at(0, 407_350, 0);
    let lit: Vec<usize> = lit_of(&cells(&m, 0))
        .iter()
        .enumerate()
        .filter_map(|(i, &l)| l.then_some(i))
        .collect();
    // decade 1 -> 5 (index 9+4), decade 2 -> 3 (18+2), decade 3 -> 7 (27+6), decade 5 -> 4 (45+3).
    assert_eq!(lit, vec![13, 20, 33, 48]);
    m.set_score_at(0, 0, 10);
    assert!(
        lit_of(&cells(&m, 10)).iter().all(|l| !l),
        "0 lights nothing"
    );
}

/// C: `text = "{persist:key}"` lights from the persist value, not the score.
#[test]
fn lamps_follow_a_persist_source() {
    let (layer, mk) = decade_rows_layout("text = \"{persist:ball}\"");
    let mut m = lcd_model(&layer);
    m.set_persist_names(["ball"]);
    m.set_score_at(0, 999_999, 0);
    for v in [0i64, 3, 42, 900_001, -7] {
        assert!(m.persist_mut().set(0, v));
        let got = lit_of(&cells(&m, 50));
        assert_eq!(got, expected_lit(v, &mk), "persist {v}");
    }
    // An explicit "{score}" source is the live score.
    let (layer, mk) = decade_rows_layout("text = \"{score}\"");
    let mut m = lcd_model(&layer);
    m.set_score_at(0, 52_013, 0);
    assert_eq!(lit_of(&cells(&m, 0)), expected_lit(52_013, &mk));
}

/// C: the lamp bank shows the current player's score.
#[test]
fn lamps_follow_the_current_player() {
    let (layer, mk) = decade_rows_layout("");
    let mut m = lcd_model(&layer);
    m.set_score_at(0, 4050, 0);
    m.set_score_at(1, 407_350, 0);
    m.set_score_at(2, 999_999, 0);
    for (p, s) in [(0u8, 4050i64), (1, 407_350), (2, 999_999), (0, 4050)] {
        m.scores_mut().current_player = p;
        assert_eq!(lit_of(&cells(&m, 1000)), expected_lit(s, &mk), "player {p}");
    }
}

/// C: lamps switch instantly (no animation: the new set at the very tick of
/// the change and every tick after).
#[test]
fn lamps_switch_instantly() {
    let (layer, mk) = decade_rows_layout("");
    let mut m = lcd_model(&layer);
    m.set_score_at(0, 999_999, 0);
    m.set_score_at(0, 1000, 500);
    for t in [500u64, 501, 522, 560, 645, 2000] {
        assert_eq!(lit_of(&cells(&m, t)), expected_lit(1000, &mk), "t {t}");
    }
}

// ---------------------------------------------------------------------------------------
// 1d. Segment dots (contract D)
// ---------------------------------------------------------------------------------------

const SEGMENT_BITS: u16 = 0x3fff;
const PERIOD_BIT: u16 = 0x4000;
const COMMA_BIT: u16 = 0x8000;

fn segment_cells(kind: &str, digits: u32, score: i64, options: &str) -> Vec<u16> {
    let mut m = lcd_model(&dev(kind, &format!("digits = {digits}\n{options}")));
    m.set_score_at(0, score, 0);
    let c = cells(&m, 5000);
    assert_eq!(c.len(), digits as usize, "{kind} one cell per digit");
    c.iter().map(|c| c.value).collect()
}

/// The mask of a '0' glyph on `kind` (from the default render of score 0).
fn zero_mask(kind: &str) -> u16 {
    segment_cells(kind, 1, 0, "")[0]
}

/// Checks contract D for one configuration against the default render.
fn check_dots(kind: &str, digits: u32, score: i64, comma_every: u32, period_after: u32) {
    let opts = format!("comma_every = {comma_every}\nperiod_after = {period_after}");
    let got = segment_cells(kind, digits, score, &opts);
    let base = segment_cells(kind, digits, score, "");
    let zero = zero_mask(kind);
    let n = digits as usize;
    for (i, (&g, &b)) in got.iter().zip(&base).enumerate() {
        let p = (n - 1 - i) as u32;
        let ctx = format!(
            "{kind} digits {digits} score {score} comma_every {comma_every} period_after {period_after} cell p={p}: got {g:#06x} default {b:#06x}"
        );
        assert_eq!(b & !SEGMENT_BITS, 0, "defaults never set bits 14/15: {ctx}");
        // Bits 0..13 equal the default render, except that cells p <= period_after
        // display a (zero-padded) digit.
        if period_after > 0 && p <= period_after && b & SEGMENT_BITS == 0 {
            assert_eq!(g & SEGMENT_BITS, zero, "zero padding: {ctx}");
        } else {
            assert_eq!(
                g & SEGMENT_BITS,
                b & SEGMENT_BITS,
                "segments unchanged: {ctx}"
            );
        }
        let shows_digit = g & SEGMENT_BITS != 0;
        let comma = comma_every > 0 && p > 0 && p.is_multiple_of(comma_every) && shows_digit;
        let period = period_after > 0 && p == period_after;
        assert_eq!(g & COMMA_BIT != 0, comma, "comma bit: {ctx}");
        assert_eq!(g & PERIOD_BIT != 0, period, "period bit: {ctx}");
    }
}

/// D: comma / period bits across a sweep of digits, scores and options, on both
/// segment kinds.
#[test]
fn segment_comma_and_period_bits() {
    for kind in ["seven_segment", "alphanumeric"] {
        for digits in [1u32, 2, 3, 4, 6, 7, 8, 12, 24] {
            for score in [
                0i64,
                7,
                42,
                1000,
                407_350,
                1_234_567,
                999_999_999,
                12_345_678_901_234,
            ] {
                for comma_every in [0u32, 2, 3, 4, 6] {
                    let mut periods = vec![0u32, digits - 1, (digits - 1) / 2];
                    if digits > 2 {
                        periods.push(2);
                    }
                    for period_after in periods {
                        check_dots(kind, digits, score, comma_every, period_after);
                    }
                }
            }
        }
    }
}

/// D: with both options off (absent or explicit 0) bits 14 and 15 are never set,
/// for any technology.
#[test]
fn defaults_never_set_dot_bits() {
    for kind in ["seven_segment", "alphanumeric"] {
        for tech in [
            "",
            "technology = \"vfd_green\"",
            "comma_every = 0\nperiod_after = 0",
        ] {
            for digits in [1u32, 6, 24] {
                for score in [0i64, 9, 1_000_000, 407_350, -5] {
                    for v in segment_cells(kind, digits, score, tech) {
                        assert_eq!(
                            v & (PERIOD_BIT | COMMA_BIT),
                            0,
                            "{kind} {tech} {digits} {score}"
                        );
                    }
                }
            }
        }
    }
}

/// D: a `{persist:key}` numeric readout follows the same comma rule.
#[test]
fn persist_readout_gets_dots() {
    let mut m = lcd_model(&dev(
        "seven_segment",
        "digits = 8\ntext = \"{persist:ball}\"\ncomma_every = 3",
    ));
    m.set_persist_names(["ball"]);
    m.persist_mut().set(0, 1_234_567);
    let v: Vec<u16> = cells(&m, 0).iter().map(|c| c.value).collect();
    let commas: Vec<bool> = v.iter().map(|v| v & COMMA_BIT != 0).collect();
    // " 1234567": p=6 (index 1) and p=3 (index 4).
    assert_eq!(
        commas,
        vec![false, true, false, false, true, false, false, false],
        "{v:x?}"
    );
}

/// D: a free-text alphanumeric message is unaffected by comma_every / period_after.
#[test]
fn free_text_message_unaffected() {
    for text in ["HELLO 123", "1234567", "GAME OVER", "A.B,C"] {
        let src = |extra: &str| {
            dev(
                "alphanumeric",
                &format!("digits = 12\ntext = {text:?}\n{extra}"),
            )
        };
        let a: Vec<u16> = cells(&lcd_model(&src("")), 0)
            .iter()
            .map(|c| c.value)
            .collect();
        let b: Vec<u16> = cells(&lcd_model(&src("comma_every = 3\nperiod_after = 2")), 0)
            .iter()
            .map(|c| c.value)
            .collect();
        assert_eq!(a, b, "{text}");
    }
}

// ---------------------------------------------------------------------------------------
// 1e. Reel timing (contract E)
// ---------------------------------------------------------------------------------------

fn smoothstep(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

fn want_phase(age: u64, decade: usize, advance_ms: u64) -> f32 {
    let x = ((age as f32 - 22.0 * decade as f32) / advance_ms as f32).clamp(0.0, 1.0);
    smoothstep(x)
}

/// Phases of a reels device after `from -> to` at tick 1000, composed at 1000 + age.
fn reel_phases(extra: &str, digits: u32, from: i64, to: i64, age: u64) -> Vec<Cell> {
    let mut m = lcd_model(&dev("reels", &format!("digits = {digits}\n{extra}")));
    m.set_score_at(0, from, 0);
    m.set_score_at(0, to, 1000);
    let c = cells(&m, 1000 + age);
    assert_eq!(c.len(), digits as usize);
    c
}

fn check_reels(extra: &str, advance_ms: u64, digits: u32, from: i64, to: i64) {
    for age in [
        0u64, 1, 10, 21, 22, 30, 44, 60, 100, 144, 145, 150, 200, 255, 400, 999, 1000, 1110, 1200,
        5000,
    ] {
        let c = reel_phases(extra, digits, from, to, age);
        for (i, cell) in c.iter().enumerate() {
            let decade = digits as usize - 1 - i;
            let d = |s: i64| (s.max(0) as u64 / 10u64.pow(decade as u32)) % 10;
            assert_eq!(u64::from(cell.value), d(to), "value of decade {decade}");
            let want = if d(from) == d(to) {
                1.0
            } else {
                want_phase(age, decade, advance_ms)
            };
            assert!(
                (cell.phase - want).abs() <= 1e-3,
                "[{extra}] {from}->{to} age {age} decade {decade}: phase {} want {want}",
                cell.phase
            );
        }
    }
}

/// E: reel phase per decade at advance_ms 40, 145 (explicit and default) and
/// 1000, including the carry stagger across decades.
#[test]
fn reel_phase_follows_advance_ms() {
    for (extra, a) in [
        ("advance_ms = 40", 40u64),
        ("advance_ms = 145", 145),
        ("", 145),
        ("advance_ms = 1000", 1000),
        ("advance_ms = 333", 333),
    ] {
        check_reels(extra, a, 6, 0, 123_456);
        check_reels(extra, a, 6, 0, 4070);
        check_reels(extra, a, 4, 999, 1000);
        check_reels(extra, a, 6, 99_999, 100_000);
        check_reels(extra, a, 3, 120, 125);
    }
}

/// E: the default reels equal advance_ms = 145 cell for cell.
#[test]
fn reel_default_equals_145() {
    for age in [0u64, 5, 22, 50, 66, 100, 145, 167, 200, 300] {
        let a = reel_phases("", 6, 99_999, 100_000, age);
        let b = reel_phases("advance_ms = 145", 6, 99_999, 100_000, age);
        assert_eq!(a, b, "age {age}");
    }
}

// ---------------------------------------------------------------------------------------
// 1f. Docs examples
// ---------------------------------------------------------------------------------------

/// Deliverable "authoring reference": docs/AUTHORING.md carries a loadable example
/// scene (fenced ```toml kp259-example:<kind>) for every score device kind.
#[test]
fn authoring_reference_examples_load() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/AUTHORING.md");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} unreadable: {e}", path.display()));
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in text.lines() {
        let t = line.trim_end();
        match &mut open {
            None => {
                if let Some(kind) = t
                    .trim_start()
                    .strip_prefix("```")
                    .and_then(|info| info.strip_prefix("toml kp259-example:"))
                {
                    open = Some((kind.to_string(), String::new()));
                }
            }
            Some((_, body)) => {
                if t.trim_start() == "```" {
                    blocks.push(open.take().unwrap());
                } else {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }
    assert!(open.is_none(), "unterminated example block");
    let debug_name = |k: &str| match k {
        "tally" => "Tally",
        "reels" => "Reels",
        "seven_segment" => "SevenSegment",
        "alphanumeric" => "Alphanumeric",
        "score_lamps" => "ScoreLamps",
        _ => "",
    };
    for kind in DEVICE_KINDS {
        let n = blocks.iter().filter(|(k, _)| k == kind).count();
        assert!(
            n >= 1,
            "no ```toml kp259-example:{kind} block in docs/AUTHORING.md"
        );
    }
    for (kind, body) in &blocks {
        assert!(
            DEVICE_KINDS.contains(&kind.as_str()),
            "unknown example kind {kind:?}"
        );
        let scene = Scene::from_toml_str(body)
            .unwrap_or_else(|e| panic!("example {kind} does not load: {e:?}\n{body}"));
        let mut lib = SceneLibrary::new();
        lib.insert(SceneId(0), SCORE_SCENE, scene);
        let mut m = ScoreDisplayModel::new(
            ScoreDisplayConfig::Lcd(LcdSpec::new(1920, 1080).unwrap()),
            lib,
        );
        m.set_score_at(0, 407_350, 0);
        let found = [0u64, 500, 2000]
            .iter()
            .flat_map(|&t| cells(&m, t))
            .any(|c| c.kind == debug_name(kind));
        assert!(found, "example {kind} has no {kind} layer\n{body}");
    }
}

// ---------------------------------------------------------------------------------------
// 6. Property tests (contracts C and D)
// ---------------------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// C: for random layouts (random subsets of the 1-9 x 10^k lamps, k 0..=12)
    /// and random scores, the lit set is the digit decomposition and at most one
    /// lamp per decade is lit.
    #[test]
    fn lit_set_is_the_digit_decomposition(
        picks in proptest::collection::btree_set((1u64..=9, 0u32..=12), 1..=128),
        score in prop_oneof![any::<i64>(), 0i64..10_000_000_000_000, 0i64..1_000_000],
        order_seed in any::<u64>(),
    ) {
        let mut mk: Vec<(u64, u32)> = picks.into_iter().collect();
        // A deterministic shuffle so declaration order is not sorted.
        let mut s = order_seed | 1;
        for i in (1..mk.len()).rev() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            mk.swap(i, (s % (i as u64 + 1)) as usize);
        }
        let lamps: Vec<(f64, f64, u64)> = mk
            .iter()
            .enumerate()
            .map(|(i, &(m, k))| ((i % 12) as f64 / 11.0, (i / 12) as f64 / 11.0, m * 10u64.pow(k)))
            .collect();
        let mut model = lcd_model(&dev("score_lamps", &lamps_inline(&lamps)));
        model.set_score_at(0, score, 7);
        let got = lit_of(&cells(&model, 7));
        prop_assert_eq!(&got, &expected_lit(score, &mk));
        let decades: std::collections::BTreeSet<u32> = mk.iter().map(|&(_, k)| k).collect();
        let lit = got.iter().filter(|&&l| l).count();
        prop_assert!(lit <= decades.len());
    }

    /// D: comma / period bits for random digits, scores and options.
    #[test]
    fn dot_bits_follow_contract_d(
        kind in prop_oneof![Just("seven_segment"), Just("alphanumeric")],
        digits in 1u32..=24,
        score in 0i64..1_000_000_000_000_000,
        comma_every in prop_oneof![Just(0u32), 2u32..=6],
        period_frac in 0.0f64..1.0,
    ) {
        let period_after = ((f64::from(digits)) * period_frac) as u32;
        check_dots(kind, digits, score, comma_every, period_after.min(digits - 1));
    }
}

// ---------------------------------------------------------------------------------------
// The R12 windowed fixture (scripts/windowed/fixtures/kp259/scene_score.toml)
// ---------------------------------------------------------------------------------------

/// R12 fixture: the windowed evidence scene loads, shows score lamps, every
/// technology row and a customised reel bank, and at the scripted 407,350 lights
/// exactly the lamps the script's frame check expects.
#[test]
fn windowed_fixture_scene_loads_and_lights_407350() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/windowed/fixtures/kp259/scene_score.toml");
    let bytes = std::fs::read(&path).unwrap();
    let scene = Scene::from_bytes(&bytes).unwrap_or_else(|e| panic!("fixture loads: {e:?}"));
    let mut lib = SceneLibrary::new();
    lib.insert(SceneId(0), SCORE_SCENE, scene);
    let mut m = ScoreDisplayModel::new(
        ScoreDisplayConfig::Lcd(LcdSpec::new(1920, 1080).unwrap()),
        lib,
    );
    m.set_score_at(0, 407_350, 0);
    let c = cells(&m, 5000);
    let lamps: Vec<&Cell> = c.iter().filter(|c| c.kind == "ScoreLamps").collect();
    assert_eq!(lamps.len(), 55, "the 100,000 lamp and 6 rows of 9");
    // Declaration order: the 100,000 lamp, then rows 10^5 .. 10^0 of 1..9.
    let mut mk = vec![(1u64, 5u32)];
    for k in (0..6u32).rev() {
        for m in 1..=9u64 {
            mk.push((m, k));
        }
    }
    let lit: Vec<bool> = lamps.iter().map(|c| c.value == 1).collect();
    assert_eq!(lit, expected_lit(407_350, &mk));
    for kind in ["Reels", "SevenSegment", "Alphanumeric"] {
        assert!(c.iter().any(|c| c.kind == kind), "fixture shows {kind}");
    }
}
