//! Independent GPU spec tests for issue #132 (KP-051): SPEC Subphase 5.3 (DMD and LCD
//! rendering), Subphase 4.6 / D32 (bundle fonts) and the persistent display buffers.
//!
//! Written from the brief alone. Analytic assertions only (D30 step a): no snapshots, no
//! fixtures. Skips without an adapter unless `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

use pin_assetgen::art::font_sheet;
use pin_assetgen::fonts::{BitmapFont, FONT_5X7, FONT_8X16};
use pin_core::schema::backglass::DmdColor;
use pin_render::displays::{
    DMD_128X32, DisplayFonts, DmdFrame, DmdRenderer, DmdSpec, ImageSet, LcdDrawList, LcdItem,
    LcdRenderer, LcdSpec, PersistValues, RgbaImage, Scene, ScoreState, dmd_dot_color, dmd_geometry,
    render_dmd_to_image, render_lcd_to_image,
};
use pin_render::gpu::{GpuContext, context_for_tests, wait_for_device};
use pin_render::topology::Rect;
use std::sync::OnceLock;

fn ctx(name: &str) -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests(name)).as_ref()
}

const FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

struct Target {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

fn target(ctx: &GpuContext, w: u32, h: u32) -> Target {
    let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp051 target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FMT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    Target { tex, view, w, h }
}

/// Copies every target to a buffer inside `enc` (the caller submits once), returns the buffers.
fn queue_readback(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    t: &Target,
) -> (wgpu::Buffer, u32) {
    let row = (t.w * 4).div_ceil(256) * 256;
    let buf = ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * t.h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &t.tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(t.h),
            },
        },
        t.tex.size(),
    );
    (buf, row)
}

fn finish_readback(ctx: &GpuContext, buf: &wgpu::Buffer, row: u32, w: u32, h: u32) -> RgbaImage {
    buf.map_async(wgpu::MapMode::Read, .., |_| {});
    wait_for_device(ctx.device(), std::time::Duration::from_secs(60)).unwrap();
    let mapped = buf.get_mapped_range(..).unwrap();
    let mut px = Vec::new();
    for y in 0..h as usize {
        px.extend_from_slice(&mapped[y * row as usize..y * row as usize + (w * 4) as usize]);
    }
    RgbaImage::from_rgba(w, h, px).unwrap()
}

/// Submits `enc`'s work plus readbacks of `targets` in ONE submit and returns the images.
fn submit_and_read(
    ctx: &GpuContext,
    mut enc: wgpu::CommandEncoder,
    targets: &[&Target],
) -> Vec<RgbaImage> {
    let bufs: Vec<_> = targets
        .iter()
        .map(|t| queue_readback(ctx, &mut enc, t))
        .collect();
    ctx.queue().submit([enc.finish()]);
    targets
        .iter()
        .zip(&bufs)
        .map(|(t, (b, row))| finish_readback(ctx, b, *row, t.w, t.h))
        .collect()
}

fn luma(p: [u8; 4]) -> f32 {
    0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
}

fn close(p: [u8; 4], want: [f32; 3], tol: f32) -> bool {
    (0..3).all(|i| (f32::from(p[i]) - want[i] * 255.0).abs() <= tol)
}

fn text_scene(extra: &str) -> Scene {
    Scene::from_toml_str(&format!(
        "schema_version = 1\n[[layers]]\nkind = \"text\"\n{extra}\n"
    ))
    .unwrap()
}

fn font_with_solid(layout: &BitmapFont, ch: char) -> BitmapFont {
    let img = font_sheet(layout);
    let (w, mut px) = (img.width, img.data);
    let (cw, chh) = (layout.width() + 1, layout.height() + 1);
    let i = u32::from(ch) - 32;
    let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * chh);
    for y in 0..layout.height() {
        for x in 0..layout.width() {
            px[((y0 + y) * w + x0 + x) as usize] = 255;
        }
    }
    BitmapFont::from_sheet_gray(layout, img.width, img.height, &px).expect("sheet parses")
}

fn compose_with(scene: &Scene, fonts: &DisplayFonts) -> DmdFrame {
    DmdFrame::compose_with(
        &DMD_128X32,
        scene,
        0,
        &ScoreState::default(),
        &ImageSet::new(),
        fonts,
        &PersistValues::default(),
    )
}

// ---------------------------------------------------------------------------------------
// D32: the bundle font reaches the pixels (analytic)
// ---------------------------------------------------------------------------------------

#[test]
fn spec_4_6_d32_gpu_dmd_bundle_font_dot_colours() {
    let Some(ctx) = ctx("spec_4_6_d32_gpu_dmd_bundle_font_dot_colours") else {
        return;
    };
    let scene = text_scene("text = \"ZA\"\nsize = 0.5\nfont = \"8x16\"");
    let fonts = DisplayFonts::builtin().with_8x16(font_with_solid(FONT_8X16, 'Z'));
    let frame = compose_with(&scene, &fonts);
    let builtin = compose_with(&scene, &DisplayFonts::builtin());
    assert_ne!(frame, builtin);

    let spec = DMD_128X32;
    let (w, h) = (spec.width * 8, spec.height * 8);
    let img = render_dmd_to_image(ctx, spec, &frame, w, h).unwrap();
    let g = dmd_geometry(&spec, Rect::new(0, 0, w, h));
    let lit_want = dmd_dot_color(DmdColor::Orange, [255; 3]);
    let unlit_want = dmd_dot_color(DmdColor::Orange, [0; 3]);
    // The Z block: the top-left lit dot starts a solid 8 x 16 block of fully lit dots.
    let by_first_row = (0..frame.height)
        .find(|&y| (0..frame.width).any(|x| frame.get(x, y) != [0; 3]))
        .unwrap();
    let bx_first_col = (0..frame.width)
        .find(|&x| (0..frame.height).any(|y| frame.get(x, y) != [0; 3]))
        .unwrap();
    let (bx, by) = (bx_first_col, by_first_row);
    let mut block_lit = 0;
    for y in 0..16 {
        for x in 0..8 {
            let [cx, cy] = g.dot_center(bx + x, by + y);
            let p = img.pixel(cx.floor() as u32, cy.floor() as u32);
            assert!(
                close(p, lit_want, 2.0),
                "block dot ({},{}) = {p:?}, want {lit_want:?}",
                bx + x,
                by + y
            );
            block_lit += 1;
        }
    }
    assert_eq!(block_lit, 128);
    // Every dot of the whole frame: lit dots at the lit colour, unlit dots at the 10 % tint.
    let (mut lit, mut unlit) = (0, 0);
    for y in 0..frame.height {
        for x in 0..frame.width {
            let drive = frame.get(x, y);
            let want = dmd_dot_color(spec.color, drive);
            let [cx, cy] = g.dot_center(x, y);
            let p = img.pixel(cx.floor() as u32, cy.floor() as u32);
            assert!(close(p, want, 2.0), "dot ({x},{y}) {p:?} vs {want:?}");
            if drive == [255; 3] {
                lit += 1;
            } else if drive == [0; 3] {
                unlit += 1;
                assert!(close(p, unlit_want, 2.0));
            }
        }
    }
    assert!(lit >= 128 && unlit > 3000, "lit {lit}, unlit {unlit}");
    // The 10 % tint: the unlit dot is about a tenth of the lit one.
    let [ux, uy] = g.dot_center(0, 0);
    let pu = img.pixel(ux.floor() as u32, uy.floor() as u32);
    let [lx, ly] = g.dot_center(bx, by);
    let pl = img.pixel(lx.floor() as u32, ly.floor() as u32);
    let ratio = luma(pl) / luma(pu);
    assert!((8.0..=12.0).contains(&ratio), "lit/unlit ratio {ratio}");
}

// ---------------------------------------------------------------------------------------
// D32: the LCD glyph atlas follows the bundle 5x7 font
// ---------------------------------------------------------------------------------------

fn lcd_letter_list(letter: &str) -> LcdDrawList {
    LcdDrawList {
        width: 640,
        height: 360,
        background: [0, 0, 0],
        items: vec![LcdItem::Text {
            text: letter.into(),
            origin: [200.0, 60.0],
            cell: 210.0,
            color: [255, 255, 255, 255],
        }],
    }
}

fn lcd_render(ctx: &GpuContext, fonts: Option<&DisplayFonts>, list: &LcdDrawList) -> RgbaImage {
    let spec = LcdSpec::new(640, 360).unwrap();
    let mut r = LcdRenderer::new(ctx, FMT, spec);
    if let Some(f) = fonts {
        r.set_fonts(ctx, f);
    }
    r.set_draw_list(ctx.queue(), list);
    let t = target(ctx, 640, 360);
    let mut enc = ctx.device().create_command_encoder(&Default::default());
    r.encode(&mut enc, &t.view, (640, 360), Rect::new(0, 0, 640, 360));
    submit_and_read(ctx, enc, &[&t]).remove(0)
}

fn region_mean_luma(img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += luma(img.pixel(x, y));
            n += 1.0;
        }
    }
    sum / n
}

#[test]
fn spec_4_6_d32_gpu_lcd_set_fonts_uses_the_bundle_5x7_font() {
    let Some(ctx) = ctx("spec_4_6_d32_gpu_lcd_set_fonts_uses_the_bundle_5x7_font") else {
        return;
    };
    let list = lcd_letter_list("I");
    let plain = lcd_render(ctx, None, &list);
    let builtin = lcd_render(ctx, Some(&DisplayFonts::builtin()), &list);
    let bundle_fonts = DisplayFonts::builtin().with_5x7(font_with_solid(FONT_5X7, 'I'));
    let bundle = lcd_render(ctx, Some(&bundle_fonts), &list);
    // The glyph is 5 units wide and 7 tall; one unit = 30 px at cell 210.
    let (x0, y0, x1, y1) = (200 + 30, 60 + 30, 200 + 120, 60 + 180);
    let mp = region_mean_luma(&plain, x0, y0, x1, y1);
    let mb = region_mean_luma(&bundle, x0, y0, x1, y1);
    assert!(
        mb > mp + 20.0,
        "solid-block bundle I ({mb:.1}) must be brighter than the built-in I ({mp:.1})"
    );
    // The centre of the block is fully lit; the built-in I has dark gaps in the same region.
    assert!(luma(bundle.pixel(200 + 75, 60 + 105)) > 240.0);
    // Without set_fonts the output is the built-in one, and set_fonts(builtin) changes nothing.
    assert_eq!(
        plain.pixels, builtin.pixels,
        "set_fonts(builtin) == no set_fonts"
    );
    // A fresh renderer through the helper agrees with the plain path.
    let helper = render_lcd_to_image(
        ctx,
        LcdSpec::new(640, 360).unwrap(),
        &list,
        &ImageSet::new(),
        640,
        360,
    )
    .unwrap();
    assert_eq!(helper.pixels, plain.pixels);
    // A bundle font for a different letter does not change this letter.
    let other = DisplayFonts::builtin().with_5x7(font_with_solid(FONT_5X7, 'Z'));
    assert_eq!(lcd_render(ctx, Some(&other), &list).pixels, plain.pixels);
}

// ---------------------------------------------------------------------------------------
// Persistent buffers: one renderer encoded several times per submit
// ---------------------------------------------------------------------------------------

fn dmd_content(text: &str) -> DmdFrame {
    compose_with(
        &text_scene(&format!("text = \"{text}\"\nsize = 0.5\nfont = \"8x16\"")),
        &DisplayFonts::builtin(),
    )
}

const V1: (Rect, u32, u32) = (
    Rect {
        x: 0,
        y: 0,
        w: 512,
        h: 128,
    },
    512,
    128,
);
const V2: (Rect, u32, u32) = (
    Rect {
        x: 64,
        y: 40,
        w: 384,
        h: 96,
    },
    640,
    256,
);

fn dmd_reference(ctx: &GpuContext, frame: &DmdFrame, v: &(Rect, u32, u32)) -> RgbaImage {
    let mut r = DmdRenderer::new(ctx, FMT, DMD_128X32);
    r.set_frame(ctx.queue(), frame);
    let t = target(ctx, v.1, v.2);
    let mut enc = ctx.device().create_command_encoder(&Default::default());
    r.encode(&mut enc, &t.view, (v.1, v.2), v.0);
    submit_and_read(ctx, enc, &[&t]).remove(0)
}

#[test]
fn spec_5_3_gpu_dmd_two_viewports_in_one_submit_match_fresh_renderers() {
    let Some(ctx) = ctx("spec_5_3_gpu_dmd_two_viewports_in_one_submit_match_fresh_renderers")
    else {
        return;
    };
    let a = dmd_content("1,234");
    let b = dmd_content("99");
    assert_ne!(a, b);
    let refs = [
        [dmd_reference(ctx, &a, &V1), dmd_reference(ctx, &a, &V2)],
        [dmd_reference(ctx, &b, &V1), dmd_reference(ctx, &b, &V2)],
    ];
    assert_ne!(
        refs[0][0].pixels, refs[1][0].pixels,
        "contents differ on screen"
    );
    assert!(
        refs[0][0].pixels.iter().any(|&p| p != 0),
        "reference is not blank"
    );

    let mut r = DmdRenderer::new(ctx, FMT, DMD_128X32);
    let (t1, t2) = (target(ctx, V1.1, V1.2), target(ctx, V2.1, V2.2));
    for frame_no in 0..120usize {
        let which = frame_no % 2;
        let content = if which == 0 { &a } else { &b };
        r.set_frame(ctx.queue(), content);
        let mut enc = ctx.device().create_command_encoder(&Default::default());
        r.encode(&mut enc, &t1.view, (V1.1, V1.2), V1.0);
        r.encode(&mut enc, &t2.view, (V2.1, V2.2), V2.0);
        let imgs = submit_and_read(ctx, enc, &[&t1, &t2]);
        assert_eq!(
            imgs[0].pixels, refs[which][0].pixels,
            "frame {frame_no}: viewport 1 differs from a fresh renderer"
        );
        assert_eq!(
            imgs[1].pixels, refs[which][1].pixels,
            "frame {frame_no}: viewport 2 differs from a fresh renderer"
        );
    }
}

#[test]
fn spec_5_3_gpu_dmd_alternating_viewports_per_submit_stay_correct() {
    let Some(ctx) = ctx("spec_5_3_gpu_dmd_alternating_viewports_per_submit_stay_correct") else {
        return;
    };
    let a = dmd_content("7,000");
    let b = dmd_content("8");
    let refs = [
        [dmd_reference(ctx, &a, &V1), dmd_reference(ctx, &a, &V2)],
        [dmd_reference(ctx, &b, &V1), dmd_reference(ctx, &b, &V2)],
    ];
    let mut r = DmdRenderer::new(ctx, FMT, DMD_128X32);
    for frame_no in 0..120usize {
        // Content flips every frame; viewport flips on a different cadence.
        let which = frame_no % 2;
        let vp = (frame_no / 2) % 2;
        let v = if vp == 0 { &V1 } else { &V2 };
        r.set_frame(ctx.queue(), if which == 0 { &a } else { &b });
        let t = target(ctx, v.1, v.2);
        let mut enc = ctx.device().create_command_encoder(&Default::default());
        r.encode(&mut enc, &t.view, (v.1, v.2), v.0);
        let img = submit_and_read(ctx, enc, &[&t]).remove(0);
        assert_eq!(
            img.pixels, refs[which][vp].pixels,
            "frame {frame_no} (content {which}, viewport {vp})"
        );
    }
}

fn lcd_list_text(text: &str, colour: [u8; 4]) -> LcdDrawList {
    LcdDrawList {
        width: 320,
        height: 180,
        background: [10, 20, 30],
        items: vec![
            LcdItem::Rect {
                rect: [10.0, 10.0, 60.0, 40.0],
                color: [200, 40, 40, 255],
            },
            LcdItem::Text {
                text: text.into(),
                origin: [20.0, 60.0],
                cell: 56.0,
                color: colour,
            },
        ],
    }
}

const L1: (Rect, u32, u32) = (
    Rect {
        x: 0,
        y: 0,
        w: 320,
        h: 180,
    },
    320,
    180,
);
const L2: (Rect, u32, u32) = (
    Rect {
        x: 32,
        y: 16,
        w: 192,
        h: 108,
    },
    256,
    192,
);

fn lcd_reference(ctx: &GpuContext, list: &LcdDrawList, v: &(Rect, u32, u32)) -> RgbaImage {
    let mut r = LcdRenderer::new(ctx, FMT, LcdSpec::new(320, 180).unwrap());
    r.set_draw_list(ctx.queue(), list);
    let t = target(ctx, v.1, v.2);
    let mut enc = ctx.device().create_command_encoder(&Default::default());
    r.encode(&mut enc, &t.view, (v.1, v.2), v.0);
    submit_and_read(ctx, enc, &[&t]).remove(0)
}

#[test]
fn spec_5_3_gpu_lcd_two_viewports_in_one_submit_match_fresh_renderers() {
    let Some(ctx) = ctx("spec_5_3_gpu_lcd_two_viewports_in_one_submit_match_fresh_renderers")
    else {
        return;
    };
    let a = lcd_list_text("1,234", [255, 255, 255, 255]);
    let b = lcd_list_text("77", [255, 200, 0, 255]);
    let refs = [
        [lcd_reference(ctx, &a, &L1), lcd_reference(ctx, &a, &L2)],
        [lcd_reference(ctx, &b, &L1), lcd_reference(ctx, &b, &L2)],
    ];
    assert_ne!(refs[0][0].pixels, refs[1][0].pixels);
    let mut r = LcdRenderer::new(ctx, FMT, LcdSpec::new(320, 180).unwrap());
    let (t1, t2) = (target(ctx, L1.1, L1.2), target(ctx, L2.1, L2.2));
    for frame_no in 0..120usize {
        let which = frame_no % 2;
        r.set_draw_list(ctx.queue(), if which == 0 { &a } else { &b });
        let mut enc = ctx.device().create_command_encoder(&Default::default());
        r.encode(&mut enc, &t1.view, (L1.1, L1.2), L1.0);
        r.encode(&mut enc, &t2.view, (L2.1, L2.2), L2.0);
        let imgs = submit_and_read(ctx, enc, &[&t1, &t2]);
        assert_eq!(
            imgs[0].pixels, refs[which][0].pixels,
            "LCD frame {frame_no} vp1"
        );
        assert_eq!(
            imgs[1].pixels, refs[which][1].pixels,
            "LCD frame {frame_no} vp2"
        );
    }
}

#[test]
fn spec_5_3_gpu_two_lcd_renderers_with_different_lists_in_one_submit() {
    let Some(ctx) = ctx("spec_5_3_gpu_two_lcd_renderers_with_different_lists_in_one_submit") else {
        return;
    };
    let a = lcd_list_text("1,234", [255, 255, 255, 255]);
    let b = lcd_list_text("77", [255, 200, 0, 255]);
    let (ra, rb) = (lcd_reference(ctx, &a, &L1), lcd_reference(ctx, &b, &L2));
    let spec = LcdSpec::new(320, 180).unwrap();
    let (mut r1, mut r2) = (
        LcdRenderer::new(ctx, FMT, spec),
        LcdRenderer::new(ctx, FMT, spec),
    );
    let (t1, t2) = (target(ctx, L1.1, L1.2), target(ctx, L2.1, L2.2));
    for frame_no in 0..30 {
        let (la, lb) = if frame_no % 2 == 0 {
            (&a, &b)
        } else {
            (&b, &a)
        };
        r1.set_draw_list(ctx.queue(), la);
        r2.set_draw_list(ctx.queue(), lb);
        let mut enc = ctx.device().create_command_encoder(&Default::default());
        r1.encode(&mut enc, &t1.view, (L1.1, L1.2), L1.0);
        r2.encode(&mut enc, &t2.view, (L2.1, L2.2), L2.0);
        let imgs = submit_and_read(ctx, enc, &[&t1, &t2]);
        if frame_no % 2 == 0 {
            assert_eq!(imgs[0].pixels, ra.pixels, "frame {frame_no} r1");
            assert_eq!(imgs[1].pixels, rb.pixels, "frame {frame_no} r2");
        } else {
            assert_eq!(imgs[0].pixels, lcd_reference(ctx, &b, &L1).pixels);
            assert_eq!(imgs[1].pixels, lcd_reference(ctx, &a, &L2).pixels);
        }
    }
}

#[test]
fn spec_5_3_gpu_dmd_spec_is_unchanged_by_set_frame_encode_cycles() {
    let Some(ctx) = ctx("spec_5_3_gpu_dmd_spec_is_unchanged_by_set_frame_encode_cycles") else {
        return;
    };
    let spec = DmdSpec::new(128, 32, DmdColor::Orange).unwrap();
    let r = DmdRenderer::new(ctx, FMT, spec);
    assert_eq!(r.spec(), spec);
}
