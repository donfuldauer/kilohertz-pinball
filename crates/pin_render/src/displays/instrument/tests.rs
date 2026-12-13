use super::*;
use crate::displays::*;
use pin_core::SceneId;

fn model(src: &str) -> ScoreDisplayModel {
    let mut lib = SceneLibrary::new();
    let scene = Scene::from_toml_str(&format!("schema_version=1\n[[layers]]\n{src}")).unwrap();
    lib.insert(SceneId(0), SCORE_SCENE, scene);
    ScoreDisplayModel::new(
        ScoreDisplayConfig::Lcd(LcdSpec::new(400, 120).unwrap()),
        lib,
    )
}

fn sample(m: &ScoreDisplayModel, t: u64) -> Vec<InstrumentCell> {
    let DisplayContent::Lcd(list) = m.compose(t) else {
        panic!()
    };
    list.items
        .into_iter()
        .map(|item| match item {
            LcdItem::Instrument { cell, .. } => cell,
            _ => panic!(),
        })
        .collect()
}

#[test]
fn mechanical_carry_rolls_from_right_to_left_and_skips_to_final_score() {
    for kind in ["tally", "reels"] {
        let mut m = model(&format!("kind='{kind}'\ndigits=3"));
        m.set_score_at(0, 999, 0);
        m.set_score_at(0, 1000, 1000);
        assert_eq!(
            sample(&m, 1000)
                .iter()
                .map(|d| d.previous)
                .collect::<Vec<_>>(),
            [9, 9, 9]
        );
        m.set_score_at(0, 1000, 1020);
        m.set_score_at(1, 777, 1040);
        let moving = sample(&m, 1070);
        assert!(moving[2].phase > moving[1].phase && moving[1].phase > moving[0].phase);
        let stopped = sample(&m, 1200);
        assert!(stopped.iter().all(|c| c.phase == 1.0 && c.value == 0));
        assert_eq!(stopped, sample(&m, u64::MAX));
        m.scores_mut().current_player = 1;
        assert!(sample(&m, 1500).iter().all(|c| c.value == 7));
    }
}

#[test]
fn named_segment_drives_and_parser_errors() {
    for kind in ["tally", "reels", "seven_segment"] {
        let mut meter = model(&format!("kind='{kind}'\ntext='{{persist:ball}}'\ndigits=1"));
        meter.set_persist_names(["ball"]);
        meter.persist_mut().set(0, 3);
        meter.set_score_at(0, 982, 400);
        let cell = sample(&meter, 440)[0];
        assert_eq!(cell.value, if kind == "seven_segment" { 0xcf } else { 3 });
        assert_eq!(cell.phase, 1.0);
    }
    assert_eq!(segments('1'), 0b110);
    assert_eq!(segments('8'), 0xff);
    assert_eq!(segments('A'), 0xf7);
    assert_eq!(segments('X'), 0x2d00);
    let mut m = model("kind='alphanumeric'\ntext='A{persist:ball}'\ndigits=2");
    m.set_persist_names(["ball"]);
    m.persist_mut().set(0, 1);
    assert_eq!(
        sample(&m, 0).iter().map(|c| c.value).collect::<Vec<_>>(),
        [0xf7, 0x06]
    );
    let mut m = model("kind='seven_segment'\ndigits=4");
    m.set_score_at(0, 128, 800);
    assert_eq!(
        sample(&m, 800).iter().map(|c| c.value).collect::<Vec<_>>(),
        [0, 6, 0xdb, 0xff]
    );
    for bad in [
        "kind='tally'\ndigits=25",
        "kind='reels'\ndigits=0",
        "kind='seven_segment'\ntext='a'",
        "kind='score'\ndigits=2",
    ] {
        assert!(Scene::from_toml_str(&format!("schema_version=1\n[[layers]]\n{bad}")).is_err());
    }
}

proptest::proptest! {
    #[test]
    fn mechanical_score_identity_and_rollover(score in 0i64..,digits in 1u8..=18) {
        let mut state=ScoreState::default();
        state.scores[0]=score;
        let read=Readout{scores:&state,persist:&PersistValues::default(),advance:None};
        let displayed=cells(Instrument::Reels,digits,None,read).iter().fold(0i64,|n,c|n*10+i64::from(c.value));
        proptest::prop_assert_eq!(displayed,score%10i64.pow(u32::from(digits)));
    }
}

#[cfg(feature = "gpu-tests")]
#[test]
fn actual_era_panel_pixels_move_and_light_the_selected_segments() {
    let Some(ctx) = crate::gpu::shared_context_for_tests("KP-197 historical readouts") else {
        return;
    };
    let render = |m: &ScoreDisplayModel, t| {
        let DisplayContent::Lcd(list) = m.compose(t) else {
            panic!()
        };
        render_lcd_to_image(
            ctx,
            LcdSpec::new(400, 120).unwrap(),
            &list,
            &ImageSet::new(),
            400,
            120,
        )
        .unwrap()
    };
    for kind in ["tally", "reels", "seven_segment", "alphanumeric"] {
        let mut m = model(&format!("kind='{kind}'\ndigits=5"));
        m.set_score_at(0, 11111, 0);
        let before = render(&m, 300);
        m.set_score_at(0, 88888, 500);
        let after = render(&m, 800);
        assert_ne!(before, after);
        if matches!(kind, "tally" | "reels") {
            let moving = render(&m, 570);
            assert_ne!(moving, before);
            assert_ne!(moving, after);
            assert!(after.pixels.chunks_exact(4).filter(|p| p[1] > 130).count() > 5000);
        } else {
            // Top horizontal is lit for 8, dark for 1.
            assert!(before.pixel(40, 16)[0] < 70);
            assert!(after.pixel(40, 16)[0] > 220);
            assert!(after.pixel(40, 16)[0] > after.pixel(40, 16)[1]);
        }
    }
}
