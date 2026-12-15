use super::*;
use crate::displays::*;
use image::ImageEncoder;
use pin_core::SceneId;
use pin_core::schema::backglass::DmdColor;

pub(super) fn picture(rgb: [u8; 3], jpeg: bool) -> Vec<u8> {
    let mut frame = Vec::new();
    let pixels = rgb.repeat(16);
    if jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut frame, 90)
            .write_image(&pixels, 4, 4, image::ExtendedColorType::Rgb8)
            .unwrap();
    } else {
        image::codecs::png::PngEncoder::new(&mut frame)
            .write_image(&pixels, 4, 4, image::ExtendedColorType::Rgb8)
            .unwrap();
    }
    frame
}

fn clip() -> Vec<u8> {
    let mut data = b"KPV1".to_vec();
    for v in [4u32, 4, 10, 1, 3] {
        data.extend(v.to_le_bytes());
    }
    for (i, c) in [[255, 0, 0], [0, 255, 0], [0, 0, 255]]
        .into_iter()
        .enumerate()
    {
        let bytes = picture(c, i == 2);
        data.extend((bytes.len() as u32).to_le_bytes());
        data.extend(bytes);
    }
    data
}

#[test]
fn boundaries_and_malformed_clips() {
    let mut bytes = clip();
    let valid = VideoClip::parse(bytes.clone()).unwrap();
    assert_eq!(valid.frame_index(99), 0);
    assert_eq!(valid.frame_index(100), 1);
    assert_eq!(valid.frame_index(u64::MAX), 2);
    assert!(valid.decode_frame(3).is_err());
    assert!(valid.decode_frame(2).unwrap().pixel(0, 0)[2] >= 250);
    for (off, v) in [
        (0, 0u32),
        (4, 0),
        (4, 1921),
        (8, 1081),
        (12, 61),
        (16, 0),
        (16, 11),
        (20, 0),
        (20, 3601),
        (24, 0),
        (24, u32::MAX),
        (4, 3),
        (8, 6),
    ] {
        let mut bad = bytes.clone();
        bad[off..off + 4].copy_from_slice(&v.to_le_bytes());
        assert!(VideoClip::parse(bad).is_err());
    }
    for n in [1, 10, 22, 26, 28, bytes.len() - 1] {
        assert!(VideoClip::parse(bytes[..n].to_vec()).is_err());
    }
    bytes.push(0);
    assert!(VideoClip::parse(bytes).is_err());
    let mut corrupt = clip();
    let idat = corrupt.windows(4).position(|b| b == b"IDAT").unwrap();
    corrupt[idat + 4] ^= 0xff;
    assert!(
        VideoClip::parse(corrupt)
            .and_then(|c| c.decode_frame(0))
            .is_err()
    );
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn bounded_payloads_never_panic(data in proptest::collection::vec(proptest::prelude::any::<u8>(),0..512)){
        let mut bytes=clip()[..24].to_vec();
        bytes.extend(&data);
        let _=VideoClip::parse(bytes);
        let _=Scene::from_bytes(&data);
    }

    #[test]
    fn rational_seek(time in 0u64..,fps in 1u32..=60,den in 1u32..=65535){
        let mut bytes=clip();
        let num=fps*den;
        bytes[12..16].copy_from_slice(&num.to_le_bytes());
        bytes[16..20].copy_from_slice(&den.to_le_bytes());
        let parsed=VideoClip::parse(bytes).unwrap();
        proptest::prop_assert_eq!(parsed.frame_index(time),((time.min(3000)*u64::from(fps))/1000).min(2) as usize);
    }
}

const BODY: &str = "[[layers]]\nkind='video'\nfile='media/a.kpv'\nstart_ms=20\n";
fn library(extra: &str, layers: &str) -> SceneLibrary {
    let text = format!("schema_version=1\nduration_ms=500\n{extra}\n{BODY}{layers}");
    let mut library = SceneLibrary::new();
    library.insert(SceneId(1), "sample", Scene::from_toml_str(&text).unwrap());
    library
}
fn player(config: ScoreDisplayConfig, extra: &str, layers: &str) -> ScoreDisplayModel {
    let mut library = library(extra, layers);
    let mut warnings = Vec::new();
    let mut reads = 0;
    library.load_videos(
        |f, budget| {
            assert_eq!(f, "media/a.kpv");
            assert_eq!(budget, MAX_ENCODED);
            reads += 1;
            Ok(clip())
        },
        &mut warnings,
    );
    assert_eq!(reads, 1);
    assert!(warnings.is_empty(), "{warnings:?}");
    let mut model = ScoreDisplayModel::new(config, library);
    model.scenes_mut().show(SceneId(1), 100);
    model
}

#[test]
fn reject_paths_layer_overflow_and_isolate_bad_files() {
    for file in [
        "/a",
        "a/../b",
        "a//b",
        "https://example.org/x",
        "../a",
        "C:\\a",
        "",
    ] {
        assert!(
            Scene::from_toml_str(&format!(
                "schema_version=1\n[[layers]]\nkind='video'\nfile='{file}'"
            ))
            .is_err()
        );
    }
    assert!(Scene::from_toml_str(&format!("schema_version=1\n{}", BODY.repeat(3))).is_err());
    let mut library = library("", BODY);
    let mut warnings = Vec::new();
    library.load_videos(|_, _| Err("exceeds remaining budget".into()), &mut warnings);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("media/a.kpv"));
    assert!(library.get(SceneId(1)).is_some());
}

fn rgb() -> DmdSpec {
    DmdSpec::new(128, 32, DmdColor::Rgb).unwrap()
}
fn dots(m: &ScoreDisplayModel, t: u64) -> DmdFrame {
    let DisplayContent::Dmd(frame) = m.compose(t) else {
        panic!()
    };
    frame
}
fn lcd(m: &ScoreDisplayModel, t: u64) -> LcdDrawList {
    let DisplayContent::Lcd(list) = m.compose(t) else {
        panic!()
    };
    list
}
#[test]
fn hardware_cadence_overlay_and_hold() {
    let config = ScoreDisplayConfig::Dmd(rgb());
    let m = player(config, "hardware='dmd'", "alpha=0.5\n");
    assert_eq!(dots(&m, 232).get(1, 1), [128, 0, 0]);
    assert_eq!(dots(&m, 234).get(1, 1), [0, 128, 0]);
    let m = player(config, "hardware='em'", "end_ms=100\n");
    assert_eq!(dots(&m, 120).get(1, 1), [0; 3]);
    assert_eq!(dots(&m, 150).get(1, 1), [128, 0, 0]);
    assert_eq!(dots(&m, 180).get(1, 1), [255, 0, 0]);
    assert_eq!(dots(&m, 250).get(1, 1), [128, 0, 0]);
    assert_eq!(dots(&m, 300).get(1, 1), [0; 3]);
    let mut m = player(
        config,
        "repeat=true",
        "[[layers]]\nkind='text'\ntext='{score}'\n",
    );
    assert_eq!(dots(&m, 119).get(1, 1), [0; 3]);
    assert_eq!(dots(&m, 120).get(1, 1), [255, 0, 0]);
    assert_eq!(dots(&m, 220).get(1, 1), [0, 255, 0]);
    assert!(dots(&m, 599).get(1, 1)[2] > 250);
    assert_eq!(dots(&m, 620), dots(&m, 120));
    let before = dots(&m, 620);
    m.scores_mut().scores[0] = 123;
    assert_ne!(dots(&m, 620), before);
    m.scenes_mut().show(SceneId(1), 899);
    assert_eq!(dots(&m, 920).get(1, 1), [255, 0, 0]);
    let m = player(config, "", "");
    assert!(dots(&m, 600).lit_count() > 0);
    assert_eq!(dots(&m, 600).get(1, 1), [0; 3]);
}

#[test]
fn lcd_layers_reuse_frames_motion_blink_and_fallback() {
    let config = ScoreDisplayConfig::Lcd(LcdSpec::new(160, 90).unwrap());
    let m = player(
        config,
        "",
        &format!("from=[1.0,0.0]\nmove_ms=200\nblink_ms=150\n{BODY}alpha=0.5\n"),
    );
    let first = lcd(&m, 120);
    assert_eq!(first, lcd(&m, 120));
    let LcdItem::Video {
        frame, slot, rect, ..
    } = &first.items[0]
    else {
        panic!()
    };
    assert_eq!(*slot, 0);
    assert_eq!(frame.image().pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(*rect, [160.0, 0.0, 320.0, 90.0]);
    let second = lcd(&m, 220);
    let LcdItem::Video { frame, rect, .. } = &second.items[0] else {
        panic!()
    };
    assert_eq!(frame.image().pixel(0, 0), [0, 255, 0, 255]);
    assert_eq!(rect[0], 80.0);
    assert!(matches!(
        lcd(&m, 300).items.as_slice(),
        [LcdItem::Video { slot: 1, .. }]
    ));
    assert!(
        lcd(&m, 600)
            .items
            .iter()
            .any(|i| matches!(i, LcdItem::Text { .. }))
    );
}

/// SPEC 5.3: two same-size samples of the same slot in one submission.
#[cfg(feature = "gpu-tests")]
#[test]
fn recorded_lcd_video_keeps_each_frame() {
    use crate::topology::Rect;

    let Some(ctx) = crate::gpu::shared_context_for_tests("recorded LCD video") else {
        return;
    };
    let spec = LcdSpec::new(160, 90).unwrap();
    let model = player(ScoreDisplayConfig::Lcd(spec), "repeat=true", "");
    let mut renderer = LcdRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, spec);
    let image = crate::displays::quad::render_offscreen(ctx, 320, 90, |encoder, view| {
        for (x, t) in [(0, 120), (160, 220)] {
            let list = lcd(&model, t);
            assert!(renderer.set_draw_list(ctx.queue(), &list));
            assert!(!renderer.set_draw_list(ctx.queue(), &list));
            renderer.encode(encoder, view, (320, 90), Rect::new(x, 0, 160, 90));
        }
    })
    .unwrap();
    assert_eq!(image.pixel(80, 45), [255, 0, 0, 255]);
    assert_eq!(image.pixel(240, 45), [0, 255, 0, 255]);
    assert_eq!(renderer.texture_count(), 2, "white and a single video slot");
}

#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_video_channels_repeat_fallback_and_texture_bound() {
    let Some(ctx) = crate::gpu::shared_context_for_tests("KP-196 display video") else {
        return;
    };
    let spec = LcdSpec::new(160, 90).unwrap();
    let m = player(
        ScoreDisplayConfig::Lcd(spec),
        "repeat=true",
        "[[layers]]\nkind='text'\ntext='{score}'\n",
    );
    let d = player(ScoreDisplayConfig::Dmd(rgb()), "repeat=true", "");
    let mut renderer = LcdRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, spec);
    for (t, channel) in [(120, 0), (219, 0), (220, 1), (450, 2), (620, 0)] {
        let list = lcd(&m, t);
        renderer.set_draw_list(ctx.queue(), &list);
        assert!(!renderer.set_draw_list(ctx.queue(), &list));
        let image = crate::displays::quad::render_offscreen(ctx, 160, 90, |encoder, view| {
            renderer.encode(
                encoder,
                view,
                (160, 90),
                crate::topology::Rect::new(0, 0, 160, 90),
            );
        })
        .unwrap();
        let matrix = render_dmd_to_image(ctx, rgb(), &dots(&d, t), 640, 160).unwrap();
        for (img, x, y) in [(&image, 4, 4), (&matrix, 2, 2)] {
            let color = img.pixel(x, y);
            assert!(
                color[channel] > 245 && color[(channel + 1) % 3] < 45,
                "{t}ms {color:?}"
            );
        }
    }
    let two = player(ScoreDisplayConfig::Lcd(spec), "repeat=true", BODY);
    for t in (120..2500).step_by(100) {
        renderer.set_draw_list(ctx.queue(), &lcd(&two, t));
    }
    assert_eq!(renderer.texture_count(), 3);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn hd_stream_seeks_off_thread_and_survives_bank_replacement() {
    let mut data = b"KPV1".to_vec();
    for v in [1280u32, 720, 25, 1, 10] {
        data.extend(v.to_le_bytes())
    }
    let mut frame = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut frame)
        .write_image(
            &[0, 255, 0].repeat(1280 * 720),
            1280,
            720,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    for _ in 0..10 {
        data.extend((frame.len() as u32).to_le_bytes());
        data.extend(&frame);
    }
    let mut lib = library("", "");
    let mut warnings = Vec::new();
    lib.load_videos(|_, _| Ok(data.clone()), &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    let copy = lib.clone();
    assert_eq!(
        copy.videos.0.as_ref().unwrap().clips["media/a.kpv"]
            .resident
            .len(),
        1
    );
    let cache = copy.videos.0.as_ref().unwrap().cache.as_ref().unwrap();
    let during_decode = cache.pause_miss(0);
    assert!(copy.videos.sample(0, "media/a.kpv", 360).is_none());
    during_decode(&mut || lib.load_videos(|_, _| Ok(clip()), &mut warnings));
    let old = copy.videos.sample(0, "media/a.kpv", 360).unwrap();
    assert!(old.image().pixel(1279, 719)[1] > 250);
    assert_eq!(
        lib.videos
            .sample(0, "media/a.kpv", 0)
            .unwrap()
            .image()
            .width,
        4
    );

    let during_seek = cache.pause_miss(0);
    assert!(copy.videos.sample(0, "media/a.kpv", 80).is_none());
    during_seek(&mut || {
        assert_eq!(copy.videos.sample(0, "media/a.kpv", 360).unwrap(), old);
    });
    assert_eq!(copy.videos.sample(0, "media/a.kpv", 360).unwrap(), old);
}
