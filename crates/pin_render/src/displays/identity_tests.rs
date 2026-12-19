//! The plain test table and the built-in scenes render exactly as they did
//! before per-table typography existed: their scenes request no face, so
//! every composed DMD frame and LCD draw list must keep its bytes. The
//! expected digests were measured on the commit before the faces were added.

use super::*;

/// FNV-1a, 64 bit (stable across platforms and runs).
pub(super) fn fnv(bytes: impl IntoIterator<Item = u8>) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn dmd_digest(frame: &DmdFrame) -> u64 {
    fnv(frame.dots.iter().flatten().copied())
}

fn lcd_digest(list: &LcdDrawList) -> u64 {
    fnv(format!("{list:?}").into_bytes())
}

/// A playing state with every placeholder filled.
pub(super) fn sample_state() -> ScoreState {
    ScoreState {
        scores: [1_234_560, 98_000, 0, 0],
        players: 1,
        current_player: 0,
        ball: 1,
        credits: 3,
    }
}

const GREYBOX: [(&str, &str); 4] = [
    (
        "scene_attract",
        include_str!("../../../../tables/greybox/display/scene_attract.toml"),
    ),
    (
        "scene_score",
        include_str!("../../../../tables/greybox/display/scene_score.toml"),
    ),
    (
        "scene_game_over",
        include_str!("../../../../tables/greybox/display/scene_game_over.toml"),
    ),
    (
        "scene_powerball_mania",
        include_str!("../../../../tables/greybox/display/scene_powerball_mania.toml"),
    ),
];

const TIMES: [u64; 4] = [0, 150, 900, 2_500];

fn digests() -> Vec<(String, u64)> {
    let images = ImageSet::new();
    let mut out = Vec::new();
    let mut one = |name: String, scene: &Scene| {
        for players in [1u8, 3] {
            let mut st = sample_state();
            st.players = players;
            for t in TIMES {
                let dmd = DmdFrame::compose(&DMD_128X32, scene, t, &st, &images);
                out.push((format!("{name} p{players} {t} dmd"), dmd_digest(&dmd)));
                let lcd = LcdDrawList::compose(&LcdSpec::default(), scene, t, &st, &images);
                out.push((format!("{name} p{players} {t} lcd"), lcd_digest(&lcd)));
            }
        }
    };
    for (name, text) in GREYBOX {
        one(
            format!("greybox/{name}"),
            &Scene::from_toml_str(text).unwrap(),
        );
    }
    for (name, _) in PLACEHOLDER_SCENES {
        one(format!("builtin/{name}"), &placeholder_scene(name).unwrap());
    }
    out
}

/// One digest over every greybox and built-in scene composition (DMD frame
/// bytes and LCD draw lists, one and three players, four moments). Measured
/// on the commit before per-table faces existed.
const BEFORE: u64 = 3_241_347_367_361_787_729;

#[test]
fn greybox_and_builtin_scenes_compose_byte_identically() {
    let all = digests();
    let total = fnv(all.iter().flat_map(|(_, d)| d.to_le_bytes()));
    assert_eq!(
        total, BEFORE,
        "greybox / built-in scene output changed: {all:#x?}"
    );
}
