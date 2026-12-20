use super::*;
use crate::displays::*;
use pin_core::SceneId;

fn model(src: &str) -> ScoreDisplayModel {
    model_sized(src, 400, 120)
}

fn model_sized(src: &str, w: u32, h: u32) -> ScoreDisplayModel {
    let mut lib = SceneLibrary::new();
    let scene = Scene::from_toml_str(&format!("schema_version=1\n[[layers]]\n{src}")).unwrap();
    lib.insert(SceneId(0), SCORE_SCENE, scene);
    ScoreDisplayModel::new(ScoreDisplayConfig::Lcd(LcdSpec::new(w, h).unwrap()), lib)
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
        let displayed=cells(Instrument::Reels,digits,None,&InstrumentStyle::default(),read).iter().fold(0i64,|n,c|n*10+i64::from(c.value));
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

// ---------------------------------------------------------------------------
// KP-259 (#564): score lamps, segment technologies, customisation.

fn scene(src: &str) -> Result<Scene, SceneError> {
    Scene::from_toml_str(&format!("schema_version=1\n[[layers]]\n{src}"))
}

fn style_of(src: &str) -> (SceneLayer, InstrumentStyle) {
    let layer = scene(src).unwrap().layers.remove(0);
    let style = layer.style.clone();
    (layer, style)
}

fn lamps_src(extra: &str, lamps: &[(f32, f32, u64)]) -> String {
    let mut s = format!("kind='score_lamps'\n{extra}\n");
    for (x, y, v) in lamps {
        s.push_str(&format!("[[layers.lamps]]\nx={x}\ny={y}\nvalue={v}\n"));
    }
    s
}

fn values(m: &ScoreDisplayModel, t: u64) -> Vec<u16> {
    sample(m, t).iter().map(|c| c.value).collect()
}

/// Requirement 3/4 (TESTS 1): every new field accepted at both bounds and
/// rejected just outside; none of the rejections panics.
#[test]
fn kp259_field_bounds_accept_and_reject() {
    let lamp = "[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10";
    let ok = [
        "kind='seven_segment'\nghosting=0.5".to_owned(),
        "kind='seven_segment'\nghosting=0.0".to_owned(),
        "kind='alphanumeric'\nglow=0.0".to_owned(),
        "kind='alphanumeric'\nglow=1.0".to_owned(),
        "kind='seven_segment'\ncomma_every=0".to_owned(),
        "kind='seven_segment'\ncomma_every=2".to_owned(),
        "kind='seven_segment'\ncomma_every=6".to_owned(),
        "kind='seven_segment'\ndigits=4\nperiod_after=3".to_owned(),
        "kind='seven_segment'\nperiod_after=0".to_owned(),
        "kind='tally'\nvalues_per_division=1".to_owned(),
        "kind='tally'\nvalues_per_division=2".to_owned(),
        "kind='tally'\nvalues_per_division=5".to_owned(),
        "kind='reels'\nadvance_ms=40".to_owned(),
        "kind='reels'\nadvance_ms=1000".to_owned(),
        "kind='reels'\nnumber_font='8x16'".to_owned(),
        "kind='reels'\nnumber_font='5x7'".to_owned(),
        "kind='tally'\nface_color='#123456'\nprint_color='#ABCDEF'\npointer_color='#00ff00'"
            .to_owned(),
        "kind='reels'\nface_color='#123456'\nnumber_color='#abcdef'\nbezel_color='#000000'"
            .to_owned(),
        "kind='score_lamps'\nglow=0.0\nunlit_color='#000000'\nprint_color='#ffffff'\ntext='{score}'\n"
            .to_owned()
            + lamp,
        "kind='score_lamps'\nglow=1.0\n".to_owned() + lamp,
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.0\ny=1.0\nvalue=1\nradius=0.005\nlabel='A'"
            .to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=1.0\ny=0.0\nvalue=9000000000000\nradius=0.25\nlabel='123456789012'"
            .to_owned(),
        "kind='score_lamps'\nlamps=[{x=0.1,y=0.2,value=90},{x=0.1,y=0.2,value=90}]".to_owned(),
        lamps_src("", &[(0.5, 0.5, 100_000); MAX_SCORE_LAMPS]),
    ];
    for src in &ok {
        assert!(scene(src).is_ok(), "{src}: {:?}", scene(src));
    }
    let bad = [
        "kind='seven_segment'\nghosting=0.51".to_owned(),
        "kind='seven_segment'\nghosting=-0.01".to_owned(),
        "kind='seven_segment'\nghosting=nan".to_owned(),
        "kind='seven_segment'\nghosting=inf".to_owned(),
        "kind='alphanumeric'\nglow=1.01".to_owned(),
        "kind='alphanumeric'\nglow=-0.0001".to_owned(),
        "kind='alphanumeric'\nglow=-inf".to_owned(),
        "kind='seven_segment'\ncomma_every=1".to_owned(),
        "kind='seven_segment'\ncomma_every=7".to_owned(),
        "kind='seven_segment'\ncomma_every=-2".to_owned(),
        "kind='seven_segment'\ndigits=4\nperiod_after=4".to_owned(),
        "kind='seven_segment'\nperiod_after=-1".to_owned(),
        "kind='seven_segment'\nperiod_after=9223372036854775807".to_owned(),
        "kind='seven_segment'\ntechnology='nixie'".to_owned(),
        "kind='tally'\nvalues_per_division=3".to_owned(),
        "kind='tally'\nvalues_per_division=0".to_owned(),
        "kind='reels'\nadvance_ms=39".to_owned(),
        "kind='reels'\nadvance_ms=1001".to_owned(),
        "kind='reels'\nadvance_ms=-145".to_owned(),
        "kind='reels'\nnumber_font='8x8'".to_owned(),
        "kind='reels'\nbezel_color='#12345'".to_owned(),
        "kind='reels'\nnumber_color='123456'".to_owned(),
        "kind='tally'\nface_color='#gg0000'".to_owned(),
        "kind='tally'\npointer_color='#ff00ff00'".to_owned(),
        "kind='score_lamps'\nunlit_color='red'\n".to_owned() + lamp,
        "kind='score_lamps'\nglow=1.5\n".to_owned() + lamp,
        "kind='score_lamps'".to_owned(),
        "kind='score_lamps'\nlamps=[]".to_owned(),
        lamps_src("", &[(0.5, 0.5, 10); MAX_SCORE_LAMPS + 1]),
        lamps_src("", &[(0.5, 0.5, 0)]),
        lamps_src("", &[(0.5, 0.5, 11)]),
        lamps_src("", &[(0.5, 0.5, 12)]),
        lamps_src("", &[(0.5, 0.5, 10_000_000_000_000)]),
        lamps_src("", &[(0.5, 0.5, 90_000_000_000_000)]),
        lamps_src("", &[(1.01, 0.5, 10)]),
        lamps_src("", &[(0.5, -0.01, 10)]),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=-10".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=nan\ny=0.5\nvalue=10".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nradius=0.004".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nradius=0.26".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nlabel=''".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nlabel='1234567890123'"
            .to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nlabel='caf\u{e9}'"
            .to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\nlabel=\"a\\tb\"".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10\ncolour='#ffffff'".to_owned(),
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5".to_owned(),
        "kind='score_lamps'\ndigits=3\n".to_owned() + lamp,
        "kind='score_lamps'\ntext='JACKPOT'\n".to_owned() + lamp,
        "kind='reels'\nfont_color='#ffffff'".to_owned(),
        "kind='score_lamps'\nlamps=[{x=0.1,y=0.2,value=99999999999999999999}]".to_owned(),
    ];
    for src in &bad {
        assert!(scene(src).is_err(), "accepted: {src}");
    }
}

/// Requirement 3: a field outside its kind's row is a load error naming the
/// field and the kind.
#[test]
fn kp259_field_on_the_wrong_kind_names_the_field() {
    let lamp = "[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=10";
    for (kind, field, extra) in [
        ("reels", "pointer_color", "pointer_color='#ffffff'"),
        ("reels", "values_per_division", "values_per_division=2"),
        ("tally", "number_color", "number_color='#ffffff'"),
        ("tally", "bezel_color", "bezel_color='#ffffff'"),
        ("tally", "number_font", "number_font='8x16'"),
        ("tally", "advance_ms", "advance_ms=100"),
        ("tally", "technology", "technology='led_red'"),
        ("reels", "ghosting", "ghosting=0.1"),
        ("reels", "glow", "glow=0.1"),
        ("seven_segment", "face_color", "face_color='#ffffff'"),
        ("alphanumeric", "print_color", "print_color='#ffffff'"),
        ("alphanumeric", "unlit_color", "unlit_color='#ffffff'"),
        ("seven_segment", "lamps", "lamps=[{x=0.1,y=0.2,value=1}]"),
        ("text", "technology", "text='A'\ntechnology='vfd_green'"),
        ("rect", "comma_every", "comma_every=3"),
        ("score", "period_after", "period_after=1"),
        ("score_lamps", "digits", &format!("digits=2\n{lamp}")),
        (
            "score_lamps",
            "technology",
            &format!("technology='led_red'\n{lamp}"),
        ),
        (
            "score_lamps",
            "face_color",
            &format!("face_color='#000000'\n{lamp}"),
        ),
        (
            "score_lamps",
            "comma_every",
            &format!("comma_every=3\n{lamp}"),
        ),
    ] {
        let err = scene(&format!("kind='{kind}'\n{extra}")).unwrap_err();
        assert_eq!(
            err,
            SceneError::Invalid(format!("layers[0]: {field} is not valid for kind {kind}")),
            "{kind}/{field}"
        );
    }
}

/// Requirement 2 (CONTRACTS B): the preset table, the defaults per kind and
/// `color` overriding only the lit colour.
#[test]
fn kp259_segment_presets_and_colour_override() {
    let expect = [
        ("led_red", [0xff, 0x27, 0x0e], 0.065, 0.35),
        ("plasma_orange", [0xff, 0x9a, 0x27], 0.065, 0.35),
        ("vfd_blue_green", [0x5f, 0xff, 0xd7], 0.12, 0.55),
        ("vfd_green", [0x7d, 0xff, 0x5a], 0.12, 0.55),
    ];
    for (name, lit, ghost, glow) in expect {
        let t = SegmentTechnology::from_name(name).unwrap();
        assert_eq!(
            (t.name(), t.lit_color(), t.ghosting(), t.glow()),
            (name, lit, ghost, glow)
        );
        for kind in ["seven_segment", "alphanumeric"] {
            let (layer, style) = style_of(&format!("kind='{kind}'\ntechnology='{name}'"));
            assert_eq!(layer.color, lit);
            assert_eq!(
                (style.technology, style.ghosting, style.glow),
                (Some(t), ghost, glow)
            );
            let (layer, style) = style_of(&format!(
                "kind='{kind}'\ntechnology='{name}'\ncolor='#010203'"
            ));
            assert_eq!(layer.color, [1, 2, 3]);
            assert_eq!((style.ghosting, style.glow), (ghost, glow));
            let (_, style) = style_of(&format!(
                "kind='{kind}'\ntechnology='{name}'\nghosting=0.2\nglow=0.9"
            ));
            assert_eq!((style.ghosting, style.glow), (0.2, 0.9));
        }
    }
    assert_eq!(SegmentTechnology::from_name("led"), None);
    assert_eq!(
        SegmentTechnology::default_for(Instrument::SevenSegment),
        SegmentTechnology::LedRed
    );
    assert_eq!(
        SegmentTechnology::default_for(Instrument::Alphanumeric),
        SegmentTechnology::PlasmaOrange
    );
    assert_eq!(
        Instrument::SevenSegment.tint(),
        SegmentTechnology::LedRed.lit_color()
    );
    assert_eq!(Instrument::ScoreLamps.tint(), DEFAULT_LAMP_LIT);
    let (seven, s7) = style_of("kind='seven_segment'");
    let (alpha, s14) = style_of("kind='alphanumeric'");
    assert_eq!(
        (seven.color, s7.technology),
        ([255, 39, 14], Some(SegmentTechnology::LedRed))
    );
    assert_eq!(
        (alpha.color, s14.technology),
        ([255, 154, 39], Some(SegmentTechnology::PlasmaOrange))
    );
    // Default and explicit preset parse to the same layer.
    assert_eq!(
        scene("kind='seven_segment'").unwrap(),
        scene("kind='seven_segment'\ntechnology='led_red'").unwrap()
    );
    assert_eq!(
        scene("kind='alphanumeric'").unwrap(),
        scene("kind='alphanumeric'\ntechnology='plasma_orange'").unwrap()
    );
}

/// Requirement 3: tally and reel fields, `face_color` winning over `color`.
#[test]
fn kp259_mechanical_fields_and_face_colour() {
    let (layer, style) = style_of(
        "kind='tally'\ncolor='#111111'\nface_color='#222222'\nprint_color='#333333'\npointer_color='#444444'\nvalues_per_division=5",
    );
    assert_eq!(layer.color, [0x22; 3]);
    assert_eq!(style.print_color, Some([0x33; 3]));
    assert_eq!(style.pointer_color, Some([0x44; 3]));
    assert_eq!(style.values_per_division, 5);
    let (layer, style) = style_of(
        "kind='reels'\nface_color='#222222'\nnumber_color='#333333'\nbezel_color='#444444'\nnumber_font='8x16'\nadvance_ms=300",
    );
    assert_eq!(layer.color, [0x22; 3]);
    assert_eq!(
        (
            style.number_color,
            style.bezel_color,
            style.number_font,
            style.advance_ms
        ),
        (Some([0x33; 3]), Some([0x44; 3]), ReelFont::Bitmap8x16, 300)
    );
    let (layer, style) = style_of("kind='reels'\ncolor='#101010'");
    assert_eq!(
        (layer.color, style),
        ([0x10; 3], InstrumentStyle::default())
    );
    assert!(scene("kind='tally'\nface_color='#222222'\ncolor='bad'").is_err());
    // Defaults of every non-device layer are today's look.
    let s = Scene::from_toml_str("schema_version=1\n[[layers]]\nkind='text'\ntext='A'").unwrap();
    assert_eq!(s.layers[0].style, InstrumentStyle::default());
}

/// Requirement 1 (CONTRACTS C): lamp parsing defaults and labels.
#[test]
fn kp259_lamp_parse_defaults_and_labels() {
    let (layer, style) = style_of(&lamps_src(
        "",
        &[
            (0.25, 0.75, 100_000),
            (0.5, 0.5, 9_000_000_000_000),
            (0.1, 0.1, 7),
        ],
    ));
    assert_eq!(layer.color, DEFAULT_LAMP_LIT);
    assert_eq!(
        layer.kind,
        LayerKind::Instrument {
            kind: Instrument::ScoreLamps,
            digits: 3,
            text: None
        }
    );
    assert_eq!(style.unlit_color, [0x3a, 0x2c, 0x18]);
    assert_eq!(style.print_color, Some([0x10; 3]));
    assert_eq!(style.glow, 0.5);
    let labels: Vec<_> = style
        .lamps
        .iter()
        .map(|l| l.label.as_str().to_owned())
        .collect();
    assert_eq!(labels, ["100,000", "9,000,000,000,000", "7"]);
    assert_eq!(style.lamps[0].radius, DEFAULT_LAMP_RADIUS);
    assert_eq!((style.lamps[0].x, style.lamps[0].y), (0.25, 0.75));
    let (_, style) = style_of(
        "kind='score_lamps'\n[[layers.lamps]]\nx=0.5\ny=0.5\nvalue=500\nradius=0.1\nlabel='FIVE HUNDRED'",
    );
    assert_eq!(style.lamps[0].label.as_str(), "FIVE HUNDRED");
    assert_eq!(style.lamps[0].radius, 0.1);
    assert_eq!(LampLabel::new(""), None);
    assert_eq!(LampLabel::new("\u{7f}"), None);
    assert_eq!(LampLabel::new(&"9".repeat(21)), None);
    assert_eq!(LampLabel::for_value(1000).as_str(), "1,000");
    assert_eq!(LampLabel::for_value(u64::MAX).as_str(), "?");
    assert_eq!(ScoreLamp::decade_of(0), None);
    assert_eq!(ScoreLamp::decade_of(90), Some((9, 1)));
    assert_eq!(ScoreLamp::decade_of(12), None);
    assert_eq!(ScoreLamp::decade_of(10_000_000_000_000), None);
    assert_eq!(ScoreLamp::decade_of(9_000_000_000_000), Some((9, 12)));
}

/// Requirement 1 (TESTS 3): known scores light exactly the right lamps, in
/// declaration order, one item per lamp; rollover, negative scores, persist
/// keys and the current player.
#[test]
fn kp259_lamps_light_the_digits_of_the_score() {
    let mut m = model(&lamps_src(
        "",
        &[
            (0.1, 0.5, 4000),
            (0.2, 0.5, 50),
            (0.3, 0.5, 3000),
            (0.4, 0.5, 40),
        ],
    ));
    m.set_score_at(0, 4050, 0);
    let cells = sample(&m, 0);
    assert_eq!(cells.len(), 4);
    assert!(cells.iter().all(|c| c.kind == Instrument::ScoreLamps));
    assert_eq!(values(&m, 0), [1, 1, 0, 0]);
    // Rollover: 104050 has no lamp above the thousands.
    m.set_score_at(0, 104_050, 10);
    assert_eq!(values(&m, 10), [1, 1, 0, 0]);
    m.set_score_at(0, 3040, 20);
    assert_eq!(values(&m, 20), [0, 0, 1, 1]);
    m.set_score_at(0, -4050, 30);
    assert_eq!(values(&m, 30), [0, 0, 0, 0]);
    // Lamps switch instantly: no ramp right after a change.
    m.set_score_at(0, 4050, 40);
    assert_eq!(values(&m, 40), [1, 1, 0, 0]);
    // Per player.
    m.set_score_at(1, 3040, 50);
    m.scores_mut().current_player = 1;
    assert_eq!(values(&m, 60), [0, 0, 1, 1]);
    m.scores_mut().current_player = 0;
    assert_eq!(values(&m, 70), [1, 1, 0, 0]);
    // Persist values.
    let mut p = model(&lamps_src(
        "text='{persist:best}'",
        &[(0.5, 0.5, 9), (0.6, 0.5, 20), (0.7, 0.5, 2)],
    ));
    p.set_persist_names(["best"]);
    p.persist_mut().set(0, 29);
    p.set_score_at(0, 1, 0);
    assert_eq!(values(&p, 0), [1, 1, 0]);
    // Item geometry: centre and two radii of glow, layer colour.
    let DisplayContent::Lcd(list) = m.compose(80) else {
        panic!()
    };
    let LcdItem::Instrument { rect, color, .. } = list.items[0] else {
        panic!()
    };
    let r = 0.04 * 120.0;
    let want = [
        0.1 * 400.0 - 2.0 * r,
        60.0 - 2.0 * r,
        40.0 + 2.0 * r,
        60.0 + 2.0 * r,
    ];
    for (a, b) in rect.iter().zip(want) {
        assert!((a - b).abs() < 1e-3, "{rect:?} vs {want:?}");
    }
    assert_eq!(color, [255, 214, 120, 255]);
}

/// A 6-decade light box with lamps 1..9 per decade shows 407350 as the
/// lamps 400,000, 7,000, 300 and 50 (zero digits light nothing).
#[test]
fn kp259_six_decade_light_box() {
    let mut lamps = vec![];
    for k in 0..6u32 {
        for d in 1..=9u64 {
            lamps.push((
                d as f32 / 10.0,
                1.0 - (k as f32 + 0.5) / 6.0,
                d * 10u64.pow(k),
            ));
        }
    }
    let mut m = model(&lamps_src("", &lamps));
    m.set_score_at(0, 407_350, 0);
    let lit: Vec<u64> = sample(&m, 0)
        .iter()
        .zip(&lamps)
        .filter(|(c, _)| c.value == 1)
        .map(|(_, l)| l.2)
        .collect();
    assert_eq!(lit, [50, 300, 7000, 400_000]);
}

fn segment_model(extra: &str, digits: u8, score: i64) -> Vec<u16> {
    let mut m = model(&format!("kind='seven_segment'\ndigits={digits}\n{extra}"));
    m.set_score_at(0, score, 0);
    values(&m, 0)
}

/// CONTRACTS D (TESTS 4): comma and period bits; digit masks unchanged.
#[test]
fn kp259_comma_and_period_bits() {
    let d = |n: usize| [0x3f, 0x06, 0xdb, 0xcf, 0xe6, 0xed, 0xfd, 0x07, 0xff, 0xef][n];
    // Defaults: never bits 14/15.
    assert_eq!(
        segment_model("", 8, 1_234_567),
        [0, d(1), d(2), d(3), d(4), d(5), d(6), d(7)]
    );
    // Commas every 3 on digits, not on blanks.
    assert_eq!(
        segment_model("comma_every=3", 8, 1_234_567),
        [
            0,
            d(1) | COMMA_BIT,
            d(2),
            d(3),
            d(4) | COMMA_BIT,
            d(5),
            d(6),
            d(7)
        ]
    );
    assert_eq!(
        segment_model("comma_every=2", 6, 50),
        [0, 0, 0, 0, d(5), d(0)]
    );
    // Period after two digits: zero padded through the period cell.
    assert_eq!(
        segment_model("period_after=2", 5, 5),
        [0, 0, d(0) | PERIOD_BIT, d(0), d(5)]
    );
    assert_eq!(
        segment_model("period_after=2\ncomma_every=2", 6, 123_456),
        [
            d(1),
            d(2) | COMMA_BIT,
            d(3),
            d(4) | COMMA_BIT | PERIOD_BIT,
            d(5),
            d(6)
        ]
    );
    // Negative score keeps its sign cell after the padding.
    assert_eq!(
        segment_model("period_after=1", 4, -5),
        [0, 0xc0, d(0) | PERIOD_BIT, d(5)]
    );
    // Free-text alphanumeric messages are unaffected.
    let mut m = model("kind='alphanumeric'\ndigits=4\ntext='AB12'\ncomma_every=2\nperiod_after=1");
    m.set_score_at(0, 0, 0);
    let cells = sample(&m, 0);
    assert_eq!(
        cells.iter().map(|c| c.value).collect::<Vec<_>>(),
        [0xf7, 0x128f, 0x06, 0xdb]
    );
    assert!(
        cells
            .iter()
            .all(|c| matches!(c.style, CellStyle::Segments { dots: false, .. }))
    );
    let plain = model("kind='alphanumeric'\ndigits=4\ntext='AB12'");
    assert_eq!(cells, sample(&plain, 0));
}

/// CONTRACTS E (TESTS 4): reel phase per decade and advance time; the
/// default equals the old hard-coded 145 ms curve exactly.
#[test]
fn kp259_reel_advance_time() {
    let old = |age: u64, i: u64| {
        let t = age.saturating_sub(22 * i).min(145) as f32 / 145.0;
        t * t * (3.0 - 2.0 * t)
    };
    for age in (0..400).step_by(7) {
        for i in 0..6 {
            assert_eq!(
                reel_phase(age, i, 145).to_bits(),
                old(age, i as u64).to_bits()
            );
        }
    }
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    assert_eq!(reel_phase(20, 0, 40), smooth(0.5));
    assert_eq!(reel_phase(40, 0, 40), 1.0);
    assert_eq!(reel_phase(500, 0, 1000), smooth(0.5));
    assert_eq!(reel_phase(522, 1, 1000), smooth(0.5));
    assert_eq!(reel_phase(1021, 1, 1000), smooth(999.0 / 1000.0));
    for (advance, at, want) in [(40u16, 1020u64, 0.5f32), (1000, 1500, 0.5)] {
        let mut m = model(&format!("kind='reels'\ndigits=1\nadvance_ms={advance}"));
        m.set_score_at(0, 1, 0);
        m.set_score_at(0, 2, 1000);
        let cell = sample(&m, at)[0];
        assert_eq!(cell.phase, smooth(want));
        assert_eq!((cell.previous, cell.value), (1, 2));
    }
    // Tally keeps 145 ms; reels with the default too.
    for kind in ["tally", "reels"] {
        let mut m = model(&format!("kind='{kind}'\ndigits=2"));
        m.set_score_at(0, 11, 0);
        m.set_score_at(0, 22, 1000);
        let c = sample(&m, 1050);
        assert_eq!((c[0].phase, c[1].phase), (old(50, 1), old(50, 0)));
    }
}

/// Requirement 5: with no customisation the quad parameters are exactly
/// today's (so the shader takes its unchanged constant path).
#[test]
fn kp259_default_params_are_unchanged() {
    for kind in ["tally", "reels", "seven_segment", "alphanumeric"] {
        let mut m = model(&format!("kind='{kind}'\ndigits=3"));
        m.set_score_at(0, 120, 0);
        m.set_score_at(0, 987, 100);
        for c in sample(&m, 150) {
            let want = match c.kind {
                Instrument::Reels => [
                    4.0,
                    f32::from(c.previous) + 16.0,
                    f32::from(c.value) + 16.0,
                    c.phase,
                ],
                Instrument::Tally => [5.0, f32::from(c.previous), f32::from(c.value), c.phase],
                Instrument::SevenSegment => [6.0, f32::from(c.value), 33.0, 0.0],
                _ => [7.0, f32::from(c.value), 33.0, 0.0],
            };
            assert_eq!(c.params(33.0, false), want);
            assert_eq!(c.style_texels(), None);
        }
    }
    // Explicit classic presets also take the constant path.
    for src in [
        "kind='seven_segment'\ntechnology='plasma_orange'",
        "kind='alphanumeric'\ntechnology='led_red'\nghosting=0.065\nglow=0.35",
    ] {
        let m = model(src);
        assert!(sample(&m, 0).iter().all(|c| c.style_texels().is_none()));
    }
}

/// Mirror of the WGSL decode in `custom_instrument`: (flags, ticks, ink,
/// accent, ghosting, glow).
fn decode(t: [u8; 20]) -> (u8, u8, [u8; 3], [u8; 3], f32, f32) {
    let u16_at = |i: usize| f32::from(u16::from_be_bytes([t[i], t[i + 1]])) / 65535.0;
    (
        t[8],
        t[9],
        [t[0], t[1], t[2]],
        [t[4], t[5], t[6]],
        u16_at(12) * 0.5,
        u16_at(16),
    )
}

proptest::proptest! {
    /// Mechanical styles reach the shader exactly through the style
    /// texture (opaque texels, so no premultiplication), and a styled
    /// cell's parameters are today's with 16 added to the mode.
    #[test]
    fn kp259_mechanical_style_texels_round_trip(
        ink in proptest::option::of(proptest::array::uniform3(0u8..)),
        accent in proptest::option::of(proptest::array::uniform3(0u8..)),
        vpd in proptest::sample::select(vec![1u8, 2, 5]),
        font16 in proptest::bool::ANY,
        prev in 0u8..10, value in 0u16..10, tally in proptest::bool::ANY,
    ) {
        let style = CellStyle::Mechanical {
            ink, accent, values_per_division: vpd,
            font: if font16 { ReelFont::Bitmap8x16 } else { ReelFont::Vector5x7 },
        };
        let kind = if tally { Instrument::Tally } else { Instrument::Reels };
        let cell = InstrumentCell { kind, value, previous: prev, phase: 0.25, style };
        let classic = InstrumentCell { style: CellStyle::CLASSIC_MECHANICAL, ..cell };
        let mut p = cell.params(10.0, true);
        p[0] -= 16.0;
        proptest::prop_assert_eq!(p, classic.params(10.0, false));
        match cell.style_texels() {
            None => proptest::prop_assert_eq!(style, CellStyle::CLASSIC_MECHANICAL),
            Some(t) => {
                proptest::prop_assert!(t.chunks_exact(4).all(|px| px[3] == 255));
                let (flags, ticks, i, a, _, _) = decode(t);
                proptest::prop_assert_eq!(flags & 1 != 0, ink.is_some());
                proptest::prop_assert_eq!(flags & 2 != 0, accent.is_some());
                proptest::prop_assert_eq!(flags & 4 != 0, font16);
                proptest::prop_assert_eq!(ticks, 10 / vpd);
                if let Some(ink) = ink { proptest::prop_assert_eq!(i, ink); }
                if let Some(acc) = accent { proptest::prop_assert_eq!(a, acc); }
            }
        }
    }

    /// Segment looks reach the shader to within 1/65535 of their range.
    #[test]
    fn kp259_segment_style_texels_round_trip(
        ghost in 0.0f32..=0.5, glow in 0.0f32..=1.0, dots in proptest::bool::ANY,
        mask in 0u16.., alpha in proptest::bool::ANY,
    ) {
        let kind = if alpha { Instrument::Alphanumeric } else { Instrument::SevenSegment };
        let cell = InstrumentCell {
            kind, value: mask, previous: 0, phase: 1.0,
            style: CellStyle::Segments { ghosting: ghost, glow, dots },
        };
        proptest::prop_assert_eq!(cell.params(40.0, true)[1], f32::from(mask));
        match cell.style_texels() {
            None => proptest::prop_assert!(!dots && ghost == CLASSIC_GHOSTING && glow == CLASSIC_GLOW),
            Some(t) => {
                let (flags, _, _, _, g, h) = decode(t);
                proptest::prop_assert_eq!(flags & 8 != 0, dots);
                proptest::prop_assert!((g - ghost).abs() <= 0.5 / 65535.0 + 1e-6);
                proptest::prop_assert!((h - glow).abs() <= 1.0 / 65535.0 + 1e-6);
            }
        }
    }

    /// The lit rule matches the decimal digit for every lamp value.
    #[test]
    fn kp259_lamp_lit_rule(score in proptest::num::i64::ANY, m in 1u64..=9, k in 0u32..=12) {
        let lamp = ScoreLamp {
            x: 0.5, y: 0.5, value: m * 10u64.pow(k), radius: 0.04,
            label: LampLabel::for_value(m * 10u64.pow(k)),
        };
        let digit = score.max(0).to_string().chars().rev().nth(k as usize)
            .map_or(0, |c| u64::from(c.to_digit(10).unwrap()));
        proptest::prop_assert_eq!(lamp.is_lit(score), digit == m);
        proptest::prop_assert_eq!(ScoreLamp::decade_of(lamp.value), Some((m as u8, k)));
        proptest::prop_assert!(lamp.label.as_str().replace(',', "") == lamp.value.to_string());
    }

    /// R11 (TESTS 2): arbitrary bytes never panic the scene parser.
    #[test]
    fn kp259_random_bytes_never_panic(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..2048)) {
        let _ = Scene::from_bytes(&bytes);
        let _ = Scene::from_toml_str(&String::from_utf8_lossy(&bytes));
    }

    /// R11 (TESTS 2): randomly mutated valid score-device scenes never
    /// panic, and every accepted one keeps its bounds.
    #[test]
    fn kp259_mutated_scenes_never_panic(
        edits in proptest::collection::vec((0usize..4096, proptest::num::u8::ANY), 1..12),
        which in 0usize..5,
    ) {
        let mut bytes = KP259_SCENES[which].as_bytes().to_vec();
        for (at, b) in edits {
            let n = bytes.len();
            bytes[at % n] = b;
        }
        if let Ok(scene) = Scene::from_bytes(&bytes) {
            for l in &scene.layers {
                let s = &l.style;
                proptest::prop_assert!((0.0..=0.5).contains(&s.ghosting) && (0.0..=1.0).contains(&s.glow));
                proptest::prop_assert!((40..=1000).contains(&s.advance_ms));
                proptest::prop_assert!(s.lamps.len() <= MAX_SCORE_LAMPS);
                for lamp in &s.lamps {
                    proptest::prop_assert!(ScoreLamp::decade_of(lamp.value).is_some());
                    proptest::prop_assert!((0.005..=0.25).contains(&lamp.radius));
                }
            }
        }
    }
}

const KP259_SCENES: [&str; 5] = [
    "schema_version = 1\n[[layers]]\nkind = \"tally\"\ndigits = 4\nface_color = \"#ffeecc\"\nprint_color = \"#202020\"\npointer_color = \"#cc0000\"\nvalues_per_division = 2\n",
    "schema_version = 1\n[[layers]]\nkind = \"reels\"\ndigits = 5\nnumber_color = \"#101010\"\nbezel_color = \"#302010\"\nnumber_font = \"8x16\"\nadvance_ms = 200\n",
    "schema_version = 1\n[[layers]]\nkind = \"seven_segment\"\ndigits = 7\ntechnology = \"vfd_green\"\nghosting = 0.1\nglow = 0.5\ncomma_every = 3\nperiod_after = 2\n",
    "schema_version = 1\n[[layers]]\nkind = \"alphanumeric\"\ndigits = 8\ntechnology = \"vfd_blue_green\"\ntext = \"{score}\"\n",
    "schema_version = 1\n[[layers]]\nkind = \"score_lamps\"\nglow = 0.6\nunlit_color = \"#302010\"\nprint_color = \"#000000\"\n[[layers.lamps]]\nx = 0.1\ny = 0.5\nvalue = 1000\nradius = 0.1\nlabel = \"1000\"\n[[layers.lamps]]\nx = 0.6\ny = 0.5\nvalue = 90\n",
];

/// Requirement 6: every `toml kp259-example:<kind>` block of the authoring
/// guide is a complete scene that parses, one per period kind.
#[test]
fn kp259_authoring_examples_parse() {
    let doc = include_str!("../../../../../docs/AUTHORING.md");
    let mut found = vec![];
    let mut rest = doc;
    while let Some(at) = rest.find("```toml kp259-example:") {
        let block = &rest[at + 3..];
        let (info, body) = block.split_once('\n').unwrap();
        let kind = info.trim_start_matches("toml kp259-example:").trim();
        let end = body.find("\n```").unwrap();
        let src = &body[..end + 1];
        assert!(src.starts_with("schema_version = 1"), "{kind}");
        let scene = Scene::from_toml_str(src).unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert!(
            scene
                .layers
                .iter()
                .any(|l| matches!(l.kind, LayerKind::Instrument { .. }))
        );
        found.push(kind.to_owned());
        rest = &body[end..];
    }
    found.sort();
    assert_eq!(
        found,
        [
            "alphanumeric",
            "reels",
            "score_lamps",
            "seven_segment",
            "tally"
        ]
    );
}

/// KP-259 GPU unit tests: analytic pixel assertions first, then the
/// regression snapshots in `instrument/snapshots/` (stored only after the
/// analytic checks pass; tolerance as `displays_gpu`).
#[cfg(feature = "gpu-tests")]
mod kp259_gpu {
    use super::*;

    const W: u32 = 400;
    const H: u32 = 120;

    fn render_at(m: &ScoreDisplayModel, t: u64, w: u32, h: u32) -> Option<RgbaImage> {
        let ctx = crate::gpu::shared_context_for_tests("KP-259 score devices")?;
        let DisplayContent::Lcd(list) = m.compose(t) else {
            panic!()
        };
        Some(
            render_lcd_to_image(
                ctx,
                LcdSpec::new(w, h).unwrap(),
                &list,
                &ImageSet::new(),
                w,
                h,
            )
            .unwrap(),
        )
    }

    fn scored(src: &str, score: i64) -> ScoreDisplayModel {
        let mut m = model(src);
        m.set_score_at(0, score, 0);
        m
    }

    fn render(src: &str, score: i64) -> Option<RgbaImage> {
        render_at(&scored(src, score), 10_000, W, H)
    }

    fn snapshot(name: &str, img: &RgbaImage) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/displays/instrument/snapshots");
        let path = dir.join(format!("{name}.png"));
        let save = |p: &std::path::Path| {
            image::save_buffer(
                p,
                &img.pixels,
                img.width,
                img.height,
                image::ColorType::Rgba8,
            )
            .unwrap()
        };
        let out = std::env::temp_dir().join("kp259_images");
        std::fs::create_dir_all(&out).unwrap();
        save(&out.join(format!("{name}.png")));
        if std::env::var("PIN_UPDATE_SNAPSHOTS").is_ok_and(|v| v.trim() == "1") {
            std::fs::create_dir_all(&dir).unwrap();
            save(&path);
            return;
        }
        let want = image::open(&path)
            .unwrap_or_else(|e| panic!("[{name}] missing snapshot {} ({e})", path.display()))
            .to_rgba8();
        assert_eq!((want.width(), want.height()), (img.width, img.height));
        let (mut sum, mut big) = (0u64, 0usize);
        for (a, b) in want.as_raw().iter().zip(&img.pixels) {
            let d = a.abs_diff(*b);
            sum += u64::from(d);
            big += usize::from(d > 16);
        }
        let n = img.pixels.len();
        assert!(
            sum as f64 / n as f64 <= 3.0 && big as f64 <= 0.02 * n as f64,
            "[{name}] differs from its snapshot"
        );
    }

    fn px(img: &RgbaImage, x: f32, y: f32) -> [u8; 3] {
        let p = img.pixel(x.round() as u32, y.round() as u32);
        [p[0], p[1], p[2]]
    }

    fn near(a: [u8; 3], b: [u8; 3], tol: u8) -> bool {
        a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tol)
    }

    /// Pixels (x, y) where two images differ.
    fn changed(a: &RgbaImage, b: &RgbaImage) -> Vec<(u32, u32)> {
        changed_by(a, b, 0)
    }

    /// Pixels (x, y) where a channel differs by more than `threshold`.
    fn changed_by(a: &RgbaImage, b: &RgbaImage, threshold: u8) -> Vec<(u32, u32)> {
        let mut out = vec![];
        for y in 0..a.height {
            for x in 0..a.width {
                let (p, q) = (a.pixel(x, y), b.pixel(x, y));
                if p.iter().zip(q).any(|(u, v)| u.abs_diff(v) > threshold) {
                    out.push((x, y));
                }
            }
        }
        out
    }

    /// CONTRACTS B: default == explicit preset; a custom lit colour equal to
    /// another preset's renders that preset; explicit default values of
    /// every other field render today's pixels.
    #[test]
    fn kp259_gpu_default_equals_explicit_preset() {
        let pairs = [
            (
                "kind='seven_segment'",
                "kind='seven_segment'\ntechnology='led_red'",
            ),
            (
                "kind='alphanumeric'",
                "kind='alphanumeric'\ntechnology='plasma_orange'",
            ),
            (
                "kind='seven_segment'\ntechnology='led_red'",
                "kind='seven_segment'\ntechnology='plasma_orange'\ncolor='#ff270e'",
            ),
            (
                "kind='alphanumeric'\ntechnology='vfd_blue_green'",
                "kind='alphanumeric'\ntechnology='vfd_green'\ncolor='#5fffd7'",
            ),
            (
                "kind='seven_segment'",
                "kind='seven_segment'\nghosting=0.065\nglow=0.35\ncomma_every=0\nperiod_after=0",
            ),
            (
                "kind='tally'",
                "kind='tally'\nvalues_per_division=1\nface_color='#ffefc8'",
            ),
            (
                "kind='reels'",
                "kind='reels'\nnumber_font='5x7'\nadvance_ms=145\ncolor='#ffefc8'",
            ),
        ];
        for (a, b) in pairs {
            let Some(ia) = render(&format!("{a}\ndigits=5"), 18_808) else {
                return;
            };
            let ib = render(&format!("{b}\ndigits=5"), 18_808).unwrap();
            assert!(ia.pixels == ib.pixels, "{a} vs {b}");
        }
    }

    /// Requirement 2: each technology's lit segments are dominated by the
    /// preset's hue and its unlit segments sit at the preset's ghosting.
    #[test]
    fn kp259_gpu_technology_lit_and_unlit_colours() {
        let mut ghost_ratio = vec![];
        for tech in SegmentTechnology::ALL {
            for kind in ["seven_segment", "alphanumeric"] {
                let Some(img) = render(
                    &format!("kind='{kind}'\ndigits=5\ntechnology='{}'", tech.name()),
                    18_888,
                ) else {
                    return;
                };
                let lit = px(&img, 120.0, 16.0);
                let unlit = px(&img, 40.0, 16.0);
                let want = tech.lit_color();
                let order = |c: [u8; 3]| {
                    let mut i = [0usize, 1, 2];
                    i.sort_by_key(|&k| std::cmp::Reverse(c[k]));
                    i[0]
                };
                assert_eq!(order(lit), order(want), "{kind} {tech:?} lit {lit:?}");
                assert!(lit[order(want)] > 220, "{kind} {tech:?} lit {lit:?}");
                // Unlit: the filter glass plus tint × ghosting.
                let v = 16.0 / 120.0;
                for c in 0..3 {
                    let tint = f32::from(want[c]) / 255.0;
                    let glass = [0.041, 0.018, 0.015][c] + tint * 0.02 * (1.0 - v);
                    let expect = (glass + tint * tech.ghosting()) * 255.0;
                    assert!(
                        (f32::from(unlit[c]) - expect).abs() <= 5.0,
                        "{kind} {tech:?} unlit {unlit:?} channel {c} expected {expect}"
                    );
                }
                let k = order(want);
                ghost_ratio.push((tech, f32::from(unlit[k]) / f32::from(lit[k])));
            }
        }
        let led = ghost_ratio[0].1;
        for (tech, r) in ghost_ratio {
            if tech.ghosting() > CLASSIC_GHOSTING {
                assert!(r > led + 0.03, "{tech:?} ghost {r} vs led {led}");
            }
        }
    }

    /// Requirement 3: ghosting changes only unlit segments; glow only the
    /// light around lit ones.
    #[test]
    fn kp259_gpu_ghosting_and_glow_change_only_their_light() {
        let Some(base) = render("kind='seven_segment'\ndigits=5", 18_888) else {
            return;
        };
        let ghost = render("kind='seven_segment'\ndigits=5\nghosting=0.3", 18_888).unwrap();
        // Lit top bar of the 8 identical, unlit top bar of the 1 brighter.
        assert!(near(px(&ghost, 120.0, 16.0), px(&base, 120.0, 16.0), 1));
        assert!(px(&ghost, 40.0, 16.0)[0] > px(&base, 40.0, 16.0)[0] + 40);
        let glow = render("kind='seven_segment'\ndigits=5\nglow=1.0", 18_888).unwrap();
        // Dark glass just above the lit top bar picks up the halo; the unlit
        // bar of the 1, far from lit segments' halo, stays within the glow
        // tail of its own lit neighbour.
        assert!(px(&glow, 120.0, 9.0)[0] > px(&base, 120.0, 9.0)[0] + 10);
        assert!(px(&glow, 120.0, 16.0)[0] >= px(&base, 120.0, 16.0)[0]);
    }

    /// CONTRACTS D: comma and period dots sit at the bottom right of their
    /// cells, lit where set and ghosted elsewhere.
    #[test]
    fn kp259_gpu_comma_and_period_dots() {
        let Some(base) = render("kind='seven_segment'\ndigits=5", 12_345) else {
            return;
        };
        let dots = render(
            "kind='seven_segment'\ndigits=5\ncomma_every=3\nperiod_after=1",
            12_345,
        )
        .unwrap();
        // The faint halo of a lit dot reaches across the glass; every
        // clearly visible change is in the dot corner of a cell.
        let diff = changed_by(&base, &dots, 24);
        assert!(!diff.is_empty());
        for (x, y) in diff {
            let u = (x % 80) as f32 / 80.0;
            let v = y as f32 / 120.0;
            assert!(
                u > 0.68 && v > 0.74,
                "change at ({x},{y}) outside the dot corner"
            );
        }
        // Dot centre of cell p: uv (0.892, 0.892). Comma at p = 3 (cell 1),
        // period at p = 1 (cell 3); the others ghosted.
        let dot = |img: &RgbaImage, cell: u32| px(img, cell as f32 * 80.0 + 71.4, 107.0)[0];
        assert!(dot(&dots, 1) > 200 && dot(&dots, 3) > 200);
        assert!(dot(&dots, 0) < 60 && dot(&dots, 2) < 60 && dot(&dots, 4) < 60);
        assert!(dot(&dots, 0) > dot(&base, 0));
    }

    fn dial_radius(x: u32, y: u32, cell: u32) -> f32 {
        let cx = (x / cell) as f32 * cell as f32 + cell as f32 * 0.5;
        let side = (cell as f32).min(H as f32);
        ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - H as f32 * 0.5).powi(2)).sqrt() / side
    }

    /// Requirement 3: each tally field changes only what it names.
    #[test]
    fn kp259_gpu_tally_fields_change_only_their_part() {
        let src = "kind='tally'\ndigits=4";
        let Some(base) = render(src, 3_517) else {
            return;
        };
        for (field, lo, hi) in [
            ("pointer_color='#1040ff'", 0.20, 0.46),
            ("print_color='#1040ff'", 0.0, 0.45),
            ("face_color='#a0e0a0'", 0.0, 0.45),
            ("values_per_division=5", 0.32, 0.45),
            ("values_per_division=2", 0.32, 0.45),
        ] {
            let img = render(&format!("{src}\n{field}"), 3_517).unwrap();
            // Threshold 16/255: tolerates cross-adapter rounding (1-few codes),
            // still far below a real field change (tens to 100+ codes).
            let diff = changed_by(&base, &img, 16);
            assert!(diff.len() > 20, "{field} changed {} pixels", diff.len());
            for (x, y) in diff {
                let r = dial_radius(x, y, 100);
                assert!((lo..=hi).contains(&r), "{field}: change at radius {r}");
            }
        }
        let blue = render(&format!("{src}\npointer_color='#1040ff'"), 3_517).unwrap();
        assert!(blue.pixels.chunks_exact(4).any(|p| p[2] > 200 && p[0] < 60));
    }

    /// Requirement 3: each reel field changes only what it names.
    #[test]
    fn kp259_gpu_reel_fields_change_only_their_part() {
        let src = "kind='reels'\ndigits=4";
        let Some(base) = render(src, 3_517) else {
            return;
        };
        let inside = |x: u32, y: u32| {
            let u = (x % 100) as f32 / 100.0 - 0.5;
            let v = y as f32 / 120.0 - 0.5;
            u.abs() < 0.46 && v.abs() < 0.47
        };
        let window = |x: u32, y: u32| {
            let u = (x % 100) as f32 / 100.0 - 0.5;
            let v = y as f32 / 120.0 - 0.5;
            u.abs() < 0.40 && v.abs() < 0.35
        };
        for (field, want_inside) in [
            ("number_color='#2050ff'", true),
            ("face_color='#a0e0a0'", true),
            ("number_font='8x16'", true),
            ("bezel_color='#2050ff'", false),
        ] {
            let img = render(&format!("{src}\n{field}"), 3_517).unwrap();
            // The bezel case runs a different shader path (`mechanical_custom`)
            // whose window pixels Metal rounds a few codes differently from
            // `mechanical`; tolerate that (<= 16/255) but not a real spill.
            let diff = if want_inside {
                changed(&base, &img)
            } else {
                changed_by(&base, &img, 16)
            };
            assert!(diff.len() > 20, "{field}");
            for (x, y) in diff {
                if want_inside {
                    assert!(inside(x, y), "{field}: change at ({x},{y})");
                } else {
                    assert!(!window(x, y), "{field}: change at ({x},{y})");
                }
            }
        }
    }

    /// The 8×16 numerals read as the digits: each digit's rendering differs
    /// from every other and has ink near the cell centre.
    #[test]
    fn kp259_gpu_reel_8x16_digits_are_distinct() {
        let Some(img) = render(
            "kind='reels'\ndigits=10\nnumber_font='8x16'\nnumber_color='#000000'",
            1_234_567_890,
        ) else {
            return;
        };
        let cell = |i: u32| -> Vec<u8> {
            (30..90)
                .flat_map(|y| (i * 40 + 6..i * 40 + 34).map(move |x| (x, y)))
                .map(|(x, y)| img.pixel(x, y)[0])
                .collect()
        };
        let cells: Vec<_> = (0..10).map(cell).collect();
        for (i, a) in cells.iter().enumerate() {
            assert!(
                a.iter().filter(|&&v| v < 80).count() > 30,
                "digit cell {i} has no ink"
            );
            for b in &cells[i + 1..] {
                assert_ne!(a, b);
            }
        }
        snapshot("kp259_reels_8x16", &img);
    }

    /// CONTRACTS C pixel contract for lit (glow > 0), lit (glow = 0) and
    /// unlit lamps on a black background.
    #[test]
    fn kp259_gpu_lamp_pixel_contract() {
        let lit = [255, 214, 120];
        let unlit = [0x3a, 0x2c, 0x18];
        let mut stored = None;
        for glow in [0.5f32, 0.0, 1.0] {
            let src = format!(
                "kind='score_lamps'\nglow={glow}\nlamps=[{{x=0.25,y=0.5,value=40,radius=0.2}},{{x=0.75,y=0.5,value=30,radius=0.2,label='LONGLABEL123'}}]"
            );
            let Some(img) = render(&src, 40) else {
                return;
            };
            let r = 0.2 * 120.0;
            for (cx, fill, lit_lamp) in [(100.0, lit, true), (300.0, unlit, false)] {
                let cy = 60.0;
                for step in 0..72 {
                    let a = step as f32 * std::f32::consts::TAU / 72.0;
                    let (s, c) = a.sin_cos();
                    for f in [0.80, 0.86, 0.95] {
                        let p = px(&img, cx + c * f * r - 0.5, cy + s * f * r - 0.5);
                        assert!(near(p, fill, 6), "glow {glow} disc {p:?} at {f}");
                    }
                    // Label inside 0.75 r: the annulus 0.78..0.97 is flat.
                    for f in [0.78, 0.9, 0.97] {
                        let p = px(&img, cx + c * f * r - 0.5, cy + s * f * r - 0.5);
                        assert!(near(p, fill, 6), "label leak {p:?} at {f}");
                    }
                    for f in [1.15, 1.35, 1.55] {
                        let p = px(&img, cx + c * f * r - 0.5, cy + s * f * r - 0.5);
                        if lit_lamp && glow > 0.0 {
                            assert!(p.iter().any(|&v| v > 0), "no glow at {f}: {p:?}");
                        } else {
                            assert_eq!(p, [0, 0, 0], "glow {glow} lit {lit_lamp} at {f}");
                        }
                    }
                    for f in [2.05, 2.3] {
                        assert_eq!(px(&img, cx + c * f * r - 0.5, cy + s * f * r - 0.5), [0; 3]);
                    }
                }
                // The printed value is there, in the print colour.
                let dark = (-9..=9)
                    .flat_map(|dy| (-17..=17).map(move |dx| (dx, dy)))
                    .filter(|&(dx, dy)| {
                        near(px(&img, cx + dx as f32, cy + dy as f32), [0x10; 3], 20)
                    })
                    .count();
                assert!(dark > 10, "label missing ({dark})");
            }
            if glow == 0.5 {
                stored = Some(img);
            }
        }
        if let Some(img) = stored {
            snapshot("kp259_lamp_contract", &img);
        }
    }

    /// A 6-decade light box at 407,350 lights exactly the 400,000, 7,000,
    /// 300 and 50 lamps.
    #[test]
    fn kp259_gpu_light_box_shows_the_score() {
        let mut lamps = vec![];
        for k in 0..6u32 {
            for d in 1..=9u64 {
                lamps.push((
                    0.05 + 0.1 * d as f32,
                    1.0 - (k as f32 + 0.5) / 6.0,
                    d * 10u64.pow(k),
                ));
            }
        }
        let mut src = lamps_src("glow=0.6", &[]);
        src.push_str("lamps=[");
        for (x, y, v) in &lamps {
            src.push_str(&format!("{{x={x},y={y},value={v},radius=0.07}},"));
        }
        src.push(']');
        let mut m = model_sized(&src, 800, 480);
        m.set_score_at(0, 407_350, 0);
        let Some(img) = render_at(&m, 0, 800, 480) else {
            return;
        };
        let mut lit = vec![];
        for (x, y, v) in &lamps {
            // Sample the flat ring at 0.9 r to the left of the centre.
            let p = px(&img, x * 800.0 - 0.9 * 0.07 * 480.0, y * 480.0);
            if near(p, [255, 214, 120], 6) {
                lit.push(*v);
            } else {
                assert!(near(p, [0x3a, 0x2c, 0x18], 6), "{v}: {p:?}");
            }
        }
        assert_eq!(lit, [50, 300, 7000, 400_000]);
        snapshot("kp259_light_box_407350", &img);
    }

    /// Snapshots of the customised devices and the four technologies,
    /// after the analytic tests above.
    #[test]
    fn kp259_gpu_device_snapshots() {
        let mut m = model_sized(
            "kind='tally'\ndigits=4\nh=0.25\nface_color='#f4e6c4'\nprint_color='#1c140c'\npointer_color='#1a3fb0'\nvalues_per_division=2\n\
             [[layers]]\nkind='reels'\ndigits=5\ny=0.25\nh=0.25\nnumber_color='#8a1010'\nbezel_color='#3a2a14'\n\
             [[layers]]\nkind='seven_segment'\ndigits=7\ny=0.5\nh=0.25\nw=0.5\ntechnology='vfd_green'\ncomma_every=3\n\
             [[layers]]\nkind='seven_segment'\ndigits=7\nx=0.5\ny=0.5\nh=0.25\nw=0.5\nperiod_after=2\n\
             [[layers]]\nkind='alphanumeric'\ndigits=8\ny=0.75\nh=0.25\nw=0.5\ntechnology='vfd_blue_green'\n\
             [[layers]]\nkind='alphanumeric'\ndigits=8\nx=0.5\ny=0.75\nh=0.25\nw=0.5\ntext='PLASMA'",
            800,
            480,
        );
        m.set_score_at(0, 1_234_567, 0);
        let Some(img) = render_at(&m, 10_000, 800, 480) else {
            return;
        };
        snapshot("kp259_devices", &img);
    }
}
