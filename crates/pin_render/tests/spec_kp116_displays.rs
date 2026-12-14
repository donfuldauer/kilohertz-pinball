//! KP-116 / #246 Independent Tester spec tests for display validation
//! (SPEC §4 4.x). Black-box: public API only, analytic assertions only.

use pin_render::displays::{DmdFrame, LcdSpec};
use proptest::prelude::*;

// REQ: SPEC §4 4.x — `LcdSpec::new` rejects zero (and any below-minimum) sizes.
#[test]
fn lcd_spec_new_rejects_zero_sizes_and_accepts_valid() {
    for (w, h) in [(32, 0), (0, 32), (0, 0), (0, 1080), (1920, 0)] {
        assert!(LcdSpec::new(w, h).is_err(), "{w}x{h} must be rejected");
    }
    let ok = LcdSpec::new(1920, 1080).expect("valid size");
    assert_eq!((ok.width, ok.height), (1920, 1080));
    let min = LcdSpec::new(16, 16).expect("minimum size");
    assert_eq!((min.width, min.height), (16, 16));
}

// REQ: SPEC §4 4.x — `DmdFrame::get` never panics and returns an unlit dot
// outside the frame or past a short `dots` vector.
#[test]
fn dmd_frame_get_short_or_empty_dots_is_unlit() {
    let mut f = DmdFrame::new(4, 3);
    f.dots.clear();
    for y in 0..3 {
        for x in 0..4 {
            assert_eq!(f.get(x, y), [0, 0, 0], "empty dots at {x},{y}");
        }
    }
    f.dots = vec![[9, 8, 7]; 5];
    assert_eq!(f.get(0, 0), [9, 8, 7]);
    assert_eq!(f.get(0, 1), [9, 8, 7]); // index 4
    assert_eq!(f.get(1, 1), [0, 0, 0]); // index 5, past the end
    assert_eq!(f.get(3, 2), [0, 0, 0]);
    assert_eq!(f.get(4, 0), [0, 0, 0]);
    assert_eq!(f.get(0, 3), [0, 0, 0]);
    assert_eq!(f.get(u32::MAX, u32::MAX), [0, 0, 0]);
    let huge = DmdFrame {
        width: u32::MAX,
        height: u32::MAX,
        dots: Vec::new(),
    };
    assert_eq!(huge.get(u32::MAX - 1, u32::MAX - 1), [0, 0, 0]);
    assert_eq!(huge.get(0, 0), [0, 0, 0]);
}

fn expected(f: &DmdFrame, x: u32, y: u32) -> [u8; 3] {
    if x >= f.width || y >= f.height {
        return [0, 0, 0];
    }
    let idx = y as u128 * f.width as u128 + x as u128;
    if idx < f.dots.len() as u128 {
        f.dots[idx as usize]
    } else {
        [0, 0, 0]
    }
}

proptest! {
    // REQ: SPEC §4 4.x — `get` never panics; equals the stored dot in range,
    // unlit otherwise (width/height <= 512, dots <= 2048, any x/y).
    #[test]
    fn dmd_frame_get_total_over_small_frames(
        width in 0u32..=512,
        height in 0u32..=512,
        dots in proptest::collection::vec(prop::array::uniform3(any::<u8>()), 0..=2048),
        x in prop_oneof![0u32..600, any::<u32>()],
        y in prop_oneof![0u32..600, any::<u32>()],
    ) {
        let f = DmdFrame { width, height, dots };
        prop_assert_eq!(f.get(x, y), expected(&f, x, y));
    }

    // REQ: SPEC §4 4.x — overflow-prone sizes (up to u32::MAX per side).
    #[test]
    fn dmd_frame_get_total_over_overflow_prone_sizes(
        width in prop_oneof![any::<u32>(), (u32::MAX - 4)..=u32::MAX],
        height in prop_oneof![any::<u32>(), (u32::MAX - 4)..=u32::MAX],
        dots in proptest::collection::vec(prop::array::uniform3(any::<u8>()), 0..=64),
        x in prop_oneof![any::<u32>(), (u32::MAX - 4)..=u32::MAX, 0u32..8],
        y in prop_oneof![any::<u32>(), (u32::MAX - 4)..=u32::MAX, 0u32..8],
    ) {
        let f = DmdFrame { width, height, dots };
        prop_assert_eq!(f.get(x, y), expected(&f, x, y));
    }
}

#[cfg(feature = "gpu-tests")]
mod gpu {
    use pin_core::LampId;
    use pin_core::schema::backglass::DmdColor;
    use pin_render::displays::{
        BackglassDesc, BackglassLayer, BackglassTexture, DmdSpec, LayerBlend, LayerLamp, LcdSpec,
        RgbaImage, ScoreDisplayConfig, ScoreTexture,
    };
    use pin_render::gpu::{GpuContext, GpuError, context_for_tests};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn ctx() -> Option<&'static GpuContext> {
        static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
        CTX.get_or_init(|| context_for_tests("spec_kp116_displays"))
            .as_ref()
    }

    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn solid(w: u32, h: u32, c: [u8; 4]) -> RgbaImage {
        RgbaImage::from_rgba(w, h, c.repeat((w * h) as usize)).unwrap()
    }

    /// Public fields let a malformed image exist: wrong byte count.
    fn bad_image() -> RgbaImage {
        RgbaImage {
            width: 4,
            height: 4,
            pixels: vec![1; 7],
        }
    }

    fn plain() -> BackglassLayer {
        BackglassLayer {
            image: solid(4, 4, [10, 20, 30, 255]),
            lamp: None,
        }
    }

    fn lit(mask: RgbaImage) -> BackglassLayer {
        BackglassLayer {
            image: solid(4, 4, [255, 255, 255, 255]),
            lamp: Some(LayerLamp {
                lamp: LampId(1),
                mask,
                blend: LayerBlend::Over,
            }),
        }
    }

    // REQ: SPEC §4 4.x — an Lcd config with a zero side is refused by
    // `ScoreTexture::new` with InvalidArgument; a valid canvas constructs;
    // an oversize texture is rejected by the separate limit check (still an
    // Err, but this test asserts only that it is not Ok).
    #[test]
    fn score_texture_rejects_zero_lcd_canvas() {
        let _g = serial();
        let Some(ctx) = ctx() else { return };
        for (w, h) in [(32, 0), (0, 32), (0, 0)] {
            let cfg = ScoreDisplayConfig::Lcd(LcdSpec {
                width: w,
                height: h,
            });
            assert!(
                matches!(
                    ScoreTexture::new(ctx, cfg, 256, 128),
                    Err(GpuError::InvalidArgument(_))
                ),
                "lcd canvas {w}x{h}"
            );
        }
        let ok = ScoreDisplayConfig::Lcd(LcdSpec::new(64, 32).unwrap());
        assert!(ScoreTexture::new(ctx, ok, 256, 128).is_ok());
        let max = ctx.device().limits().max_texture_dimension_2d;
        assert!(ScoreTexture::new(ctx, ok, max + 1, 8).is_err());
    }

    // REQ: SPEC §4 4.x — the DMD config keeps working next to the new check.
    #[test]
    fn score_texture_valid_dmd_still_constructs() {
        let _g = serial();
        let Some(ctx) = ctx() else { return };
        let cfg = ScoreDisplayConfig::Dmd(DmdSpec::new(128, 32, DmdColor::Orange).unwrap());
        assert!(ScoreTexture::new(ctx, cfg, 256, 64).is_ok());
    }

    // REQ: SPEC §4 4.x — an invalid image or mask in any position (here only
    // the last layer) makes `BackglassTexture::new` return InvalidArgument;
    // a fully valid set constructs. (No public accessor for queued uploads.)
    #[test]
    fn backglass_invalid_layer_anywhere_is_refused() {
        let _g = serial();
        let Some(ctx) = ctx() else { return };
        let valid = || BackglassDesc {
            layers: vec![plain(), lit(solid(4, 4, [255; 4])), plain(), plain()],
        };
        assert!(BackglassTexture::new(ctx, &valid(), 8, 8).is_ok());

        let mut last_image = valid();
        last_image.layers.push(BackglassLayer {
            image: bad_image(),
            lamp: None,
        });
        let mut last_mask = valid();
        last_mask.layers.push(lit(bad_image()));
        let mut first_image = valid();
        first_image.layers.insert(
            0,
            BackglassLayer {
                image: bad_image(),
                lamp: None,
            },
        );
        let mut zero_mask = valid();
        zero_mask.layers.push(lit(RgbaImage::new(0, 0)));
        for (name, d) in [
            ("bad image in last layer", last_image),
            ("bad mask in last layer", last_mask),
            ("bad image in first layer", first_image),
            ("empty mask in last layer", zero_mask),
        ] {
            assert!(
                matches!(
                    BackglassTexture::new(ctx, &d, 8, 8),
                    Err(GpuError::InvalidArgument(_))
                ),
                "{name}"
            );
        }
        // A refused set leaves the device usable: a valid set still builds.
        assert!(BackglassTexture::new(ctx, &valid(), 8, 8).is_ok());
    }
}
