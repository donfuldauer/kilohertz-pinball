//! Independent GPU spec tests for issue #430 (KP-183): SPEC §4 Subphase 1.4 deliverable 1, D19.
//!
//! Written from the brief alone (black box). The display-quad compositor pads its persistent
//! instance storage internally so that draws of fewer than six instances never let the
//! validation layer read past the buffer. Padding must never be visible: the compositor must
//! draw the same pixels whatever number of quads a draw list holds, also after its instance
//! ring has been reused, wrapped or grown.
//!
//! Analytic assertions only (D30 step a): every expected image is built from first principles
//! (clear colour, viewport background, integer-aligned opaque rectangles) and compared byte for
//! byte. No snapshots. Skips without an adapter unless `PIN_REQUIRE_GPU=1`.
//!
//! # Scene choice and adaptations (through the public displays API only)
//!
//! - The scenes are LCD draw lists (`LcdDrawList` of `LcdItem::Rect`, opaque `Blend::Over`).
//!   Each item is one quad. `LcdRenderer::encode` also draws one letterbox quad over the
//!   viewport and, once a draw list is set, one background quad, so a list of `N` items is
//!   `N + 2` quads in one draw and `N = 0` is 2 quads. A renderer with no draw list set draws
//!   only the letterbox quad (1 quad). Together the tests therefore cover 1 to 10 quads by
//!   small lists and 3 to 4 202 by the larger ones. "N" in this file always means the number of
//!   `LcdItem`s; the 1-quad case is called "no list".
//! - The brief asks for solid distinct colours on a cleared target. The target is cleared to a
//!   colour (not black, not the LCD background) by this test's own render pass and the LCD is
//!   encoded into a viewport that leaves a margin on every side (top-left included), so a
//!   padding instance with an all-zero rect that was drawn would show at the target's top-left
//!   corner, where the expected colour is the clear colour.
//! - Canvas pixels map 1:1 to target pixels (the viewport has the canvas size), the rectangles
//!   have integer corners, so coverage is exact and whole images are compared byte for byte.
//! - The rectangles do not overlap, so draw order is irrelevant to the expected image.
//! - Encodes are recorded by a renderer that is given the list through `set_draw_list`; several
//!   encodes before one submit use one target each so that every one is read back.

#![cfg(feature = "gpu-tests")]

use pin_render::displays::{LcdDrawList, LcdItem, LcdRenderer, LcdSpec};
use pin_render::gpu::{GpuContext, context_for_tests, wait_for_device};
use pin_render::topology::Rect;
use std::path::PathBuf;
use std::sync::OnceLock;

fn ctx(name: &str) -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests(name)).as_ref()
}

const FMT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The colour the target is cleared to: outside the viewport nothing may change it.
const CLEAR: [u8; 4] = [200, 100, 50, 255];
/// The LCD background colour of every list.
const BACKGROUND: [u8; 3] = [10, 20, 30];
/// Margin between the target edge and the viewport (and so the canvas), pixels.
const MARGIN: u32 = 16;

/// Where the items of a list go: a grid of `size`-pixel squares every `pitch` pixels.
#[derive(Clone, Copy)]
struct Layout {
    /// Canvas width and height (square), pixels.
    canvas: u32,
    pitch: u32,
    size: u32,
    /// Offset of the first square from the canvas corner.
    inset: u32,
}

/// 16-pixel pitch, 12-pixel squares, up to 400 items.
const STD: Layout = Layout {
    canvas: 320,
    pitch: 16,
    size: 12,
    inset: 2,
};
/// 4-pixel pitch, 3-pixel squares, up to 6 400 items.
const DENSE: Layout = Layout {
    canvas: 320,
    pitch: 4,
    size: 3,
    inset: 0,
};
/// 8-pixel pitch, 6-pixel squares, up to 64 items; small targets for long runs.
const TINY: Layout = Layout {
    canvas: 64,
    pitch: 8,
    size: 6,
    inset: 1,
};

impl Layout {
    fn cols(&self) -> u32 {
        (self.canvas - self.inset) / self.pitch
    }
    fn capacity(&self) -> usize {
        (self.cols() * self.cols()) as usize
    }
    fn target(&self) -> u32 {
        self.canvas + 2 * MARGIN
    }
    /// Canvas rectangle `[x0, y0, x1, y1]` of item `i`.
    fn rect(&self, i: usize) -> [u32; 4] {
        let (c, r) = (i as u32 % self.cols(), i as u32 / self.cols());
        let (x0, y0) = (self.inset + c * self.pitch, self.inset + r * self.pitch);
        [x0, y0, x0 + self.size, y0 + self.size]
    }
}

/// A distinct, opaque, deterministic colour for item `i` of a list with `seed` (never the
/// background or the clear colour).
fn colour(seed: u32, i: usize) -> [u8; 4] {
    let k = (i as u32).wrapping_mul(2_654_435_761) ^ seed.wrapping_mul(40_503);
    let c = [
        60 + (k >> 3) % 190,
        60 + (k >> 11) % 190,
        60 + (k >> 19) % 190,
    ];
    [c[0] as u8, c[1] as u8, c[2] as u8, 255]
}

fn list(l: &Layout, n: usize, seed: u32) -> LcdDrawList {
    assert!(n <= l.capacity(), "layout holds {} items", l.capacity());
    LcdDrawList {
        width: l.canvas,
        height: l.canvas,
        background: BACKGROUND,
        items: (0..n)
            .map(|i| {
                let r = l.rect(i);
                LcdItem::Rect {
                    rect: [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32],
                    color: colour(seed, i),
                }
            })
            .collect(),
    }
}

/// The analytic image of `n` items (or of no list at all when `n` is `None`: black letterbox
/// quad only) in target pixels, RGBA8.
fn expected(l: &Layout, n: Option<usize>, seed: u32) -> Vec<u8> {
    let t = l.target();
    let mut px = Vec::with_capacity((t * t * 4) as usize);
    for _ in 0..t * t {
        px.extend_from_slice(&CLEAR);
    }
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 4]| {
        for y in y0..y1 {
            for x in x0..x1 {
                let o = ((y * t + x) * 4) as usize;
                px[o..o + 4].copy_from_slice(&c);
            }
        }
    };
    let vp = (MARGIN, MARGIN, MARGIN + l.canvas, MARGIN + l.canvas);
    fill(vp.0, vp.1, vp.2, vp.3, [0, 0, 0, 255]);
    if let Some(n) = n {
        let bg = [BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255];
        fill(vp.0, vp.1, vp.2, vp.3, bg);
        for i in 0..n {
            let r = l.rect(i);
            fill(
                MARGIN + r[0],
                MARGIN + r[1],
                MARGIN + r[2],
                MARGIN + r[3],
                colour(seed, i),
            );
        }
    }
    px
}

struct Target {
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    size: u32,
}

fn target(ctx: &GpuContext, size: u32) -> Target {
    let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp183 target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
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
    Target { tex, view, size }
}

fn clear_pass(enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
    let _p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("kp183 clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: f64::from(CLEAR[0]) / 255.0,
                    g: f64::from(CLEAR[1]) / 255.0,
                    b: f64::from(CLEAR[2]) / 255.0,
                    a: f64::from(CLEAR[3]) / 255.0,
                }),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
}

fn queue_readback(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    t: &Target,
) -> (wgpu::Buffer, u32) {
    let row = (t.size * 4).div_ceil(256) * 256;
    let buf = ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * t.size),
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
                rows_per_image: Some(t.size),
            },
        },
        t.tex.size(),
    );
    (buf, row)
}

fn read_back(ctx: &GpuContext, bufs: &[(wgpu::Buffer, u32)], size: u32) -> Vec<Vec<u8>> {
    for (b, _) in bufs {
        b.map_async(wgpu::MapMode::Read, .., |_| {});
    }
    wait_for_device(ctx.device(), std::time::Duration::from_secs(60)).unwrap();
    bufs.iter()
        .map(|(b, row)| {
            let mapped = b.get_mapped_range(..).unwrap();
            let mut px = Vec::new();
            for y in 0..size as usize {
                let o = y * *row as usize;
                px.extend_from_slice(&mapped[o..o + (size * 4) as usize]);
            }
            px
        })
        .collect()
}

/// Encodes every list of `lists` (each into its own cleared target, in order, with
/// `set_draw_list` before each `encode`) into ONE command encoder, submits once and returns the
/// images. `None` leaves the renderer without a draw list (only valid for a fresh renderer).
fn render_group(
    ctx: &GpuContext,
    r: &mut LcdRenderer,
    l: &Layout,
    lists: &[Option<&LcdDrawList>],
) -> Vec<Vec<u8>> {
    let size = l.target();
    let mut enc = ctx.device().create_command_encoder(&Default::default());
    let mut bufs = Vec::new();
    for item in lists {
        if let Some(list) = item {
            r.set_draw_list(ctx.queue(), list);
        }
        let t = target(ctx, size);
        clear_pass(&mut enc, &t.view);
        r.encode(
            &mut enc,
            &t.view,
            (size, size),
            Rect::new(MARGIN as i32, MARGIN as i32, l.canvas, l.canvas),
        );
        bufs.push(queue_readback(ctx, &mut enc, &t));
    }
    ctx.queue().submit([enc.finish()]);
    read_back(ctx, &bufs, size)
}

fn renderer(ctx: &GpuContext, l: &Layout) -> LcdRenderer {
    LcdRenderer::new(ctx, FMT, LcdSpec::new(l.canvas, l.canvas).unwrap())
}

/// Asserts `got == want` with the first differing pixel in the message.
fn assert_image(got: &[u8], want: &[u8], l: &Layout, what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: size");
    if got == want {
        return;
    }
    let t = l.target() as usize;
    let bad = got.chunks(4).zip(want.chunks(4)).filter(|(a, b)| a != b);
    let count = bad.clone().count();
    let (i, (g, w)) = got
        .chunks(4)
        .zip(want.chunks(4))
        .enumerate()
        .find(|(_, (a, b))| a != b)
        .unwrap();
    panic!(
        "{what}: {count} pixels differ; first at ({}, {}): got {g:?}, want {w:?}",
        i % t,
        i / t
    );
}

/// The padding must not show: the corner area of the target (where an all-zero-rect instance
/// would be drawn) and the whole margin keep the clear colour.
fn assert_margin_is_clear(img: &[u8], l: &Layout, what: &str) {
    let t = l.target();
    for y in 0..t {
        for x in 0..t {
            let inside = (MARGIN..MARGIN + l.canvas).contains(&x)
                && (MARGIN..MARGIN + l.canvas).contains(&y);
            if !inside {
                let o = ((y * t + x) * 4) as usize;
                assert_eq!(&img[o..o + 4], &CLEAR, "{what}: margin pixel ({x}, {y})");
            }
        }
    }
}

fn save_ppm(name: &str, img: &[u8], size: u32) {
    let dir = PathBuf::from("/home/user/kilohertz-pinball/target/430/vk-images");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut out = format!("P6\n{size} {size}\n255\n").into_bytes();
    for p in img.chunks(4) {
        out.extend_from_slice(&p[..3]);
    }
    let _ = std::fs::write(dir.join(format!("{name}.ppm")), out);
}

// ---------------------------------------------------------------------------------------
// Deliverable 1: N = 0..=8 (and no list at all) on a fresh renderer
// ---------------------------------------------------------------------------------------

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): draw lists of N = 0, 1, 2, 3, 4, 5, 6, 7 and
/// 8 non-overlapping opaque quads on a fresh renderer (so 2 to 10 quads per draw with the
/// letterbox and background quads), plus a renderer without a list (1 quad). Every image equals
/// the analytic image byte for byte, so quad interiors have their colour, everything else is
/// background or the clear colour, and nothing (padding) shows in the margin or corner.
#[test]
fn spec_4_1_4_d19_quad_counts_0_to_8_draw_exact_pixels() {
    let Some(ctx) = ctx("spec_4_1_4_d19_quad_counts_0_to_8_draw_exact_pixels") else {
        return;
    };
    let l = STD;
    // No list: the letterbox quad only.
    let mut r = renderer(ctx, &l);
    let img = render_group(ctx, &mut r, &l, &[None]).remove(0);
    assert_image(&img, &expected(&l, None, 0), &l, "no list");
    assert_margin_is_clear(&img, &l, "no list");

    for n in 0..=8usize {
        let mut r = renderer(ctx, &l);
        let ls = list(&l, n, 7);
        let img = render_group(ctx, &mut r, &l, &[Some(&ls)]).remove(0);
        assert_image(&img, &expected(&l, Some(n), 7), &l, &format!("N={n}"));
        assert_margin_is_clear(&img, &l, &format!("N={n}"));
        // Interior pixel of every quad, stated independently of the whole-image comparison.
        for i in 0..n {
            let q = l.rect(i);
            let (cx, cy) = (MARGIN + (q[0] + q[2]) / 2, MARGIN + (q[1] + q[3]) / 2);
            let o = ((cy * l.target() + cx) * 4) as usize;
            assert_eq!(&img[o..o + 4], &colour(7, i), "N={n} quad {i} interior");
        }
        // The top-left corner of the target, where a drawn all-zero rect would land.
        assert_eq!(&img[0..4], &CLEAR, "N={n} top-left corner");
        if n == 1 || n == 5 {
            save_ppm(&format!("kp183_n{n}"), &img, l.target());
        }
    }
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): the same counts N = 0..=8 up and down on
/// ONE renderer (ascending then descending), one encode per submit, so the instance region is
/// reused between draws of different small counts; every image is still the analytic one.
#[test]
fn spec_4_1_4_d19_quad_counts_0_to_8_one_renderer_up_and_down() {
    let Some(ctx) = ctx("spec_4_1_4_d19_quad_counts_0_to_8_one_renderer_up_and_down") else {
        return;
    };
    let l = STD;
    let mut r = renderer(ctx, &l);
    let order: Vec<usize> = (0..=8).chain((0..8).rev()).collect();
    for (step, n) in order.into_iter().enumerate() {
        let seed = 100 + step as u32;
        let ls = list(&l, n, seed);
        let img = render_group(ctx, &mut r, &l, &[Some(&ls)]).remove(0);
        let what = format!("step {step} N={n}");
        assert_image(&img, &expected(&l, Some(n), seed), &l, &what);
        assert_margin_is_clear(&img, &l, &what);
    }
}

// ---------------------------------------------------------------------------------------
// Deliverable 2: reuse, wrap and growth on one renderer
// ---------------------------------------------------------------------------------------

/// The size sequence of the brief; 1 and 2 recur so reuse and growth are compared.
const SEQUENCE: [usize; 12] = [1, 5, 2, 7, 1, 3, 40, 1, 2, 300, 1, 2];

/// Renders `SEQUENCE` on one renderer with `group` encodes per submit. Every list of one size
/// is identical (same seed), so the images of one size must be identical bytes whether rendered
/// first, after reuse or after growth, and each must equal the analytic image.
fn run_sequence(ctx: &GpuContext, l: &Layout, group: usize, repeat_each: bool) {
    let mut r = renderer(ctx, l);
    let mut seq: Vec<usize> = Vec::new();
    for &n in &SEQUENCE {
        seq.push(n);
        if repeat_each {
            // The identical list twice in a row: the reuse path.
            seq.push(n);
        }
    }
    let lists: Vec<LcdDrawList> = seq.iter().map(|&n| list(l, n, 1000 + n as u32)).collect();
    let mut first: std::collections::BTreeMap<usize, Vec<u8>> = Default::default();
    let mut idx = 0;
    for chunk in lists.chunks(group) {
        let refs: Vec<Option<&LcdDrawList>> = chunk.iter().map(Some).collect();
        let imgs = render_group(ctx, &mut r, l, &refs);
        for (img, ls) in imgs.iter().zip(chunk) {
            let n = ls.items.len();
            let what = format!("group={group} repeat={repeat_each} step {idx} N={n}");
            assert_image(img, &expected(l, Some(n), 1000 + n as u32), l, &what);
            assert_margin_is_clear(img, l, &what);
            match first.get(&n) {
                Some(f) => assert_eq!(f, img, "{what}: differs from the first render of N={n}"),
                None => {
                    first.insert(n, img.clone());
                }
            }
            idx += 1;
        }
    }
    println!(
        "[kp183] group={group} repeat={repeat_each} buffer_stats (uniform slots, ring capacity) = {:?}",
        r.buffer_stats()
    );
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): sizes 1, 5, 2, 7, 1, 3, 40, 1, 2, 300, 1, 2
/// on one renderer and one context, one encode per submit: ring offsets move and the buffer
/// grows; images of the same size are identical bytes and analytically exact.
#[test]
fn spec_4_1_4_d19_reuse_and_growth_one_encode_per_submit() {
    let Some(ctx) = ctx("spec_4_1_4_d19_reuse_and_growth_one_encode_per_submit") else {
        return;
    };
    run_sequence(ctx, &STD, 1, false);
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): the same sizes with several encodes (4, then
/// the whole sequence) recorded before each submit.
#[test]
fn spec_4_1_4_d19_reuse_and_growth_several_encodes_per_submit() {
    let Some(ctx) = ctx("spec_4_1_4_d19_reuse_and_growth_several_encodes_per_submit") else {
        return;
    };
    run_sequence(ctx, &STD, 4, false);
    run_sequence(ctx, &STD, SEQUENCE.len(), false);
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): every size of the sequence rendered twice in
/// a row with the identical list (the identical-encode reuse path), in groups of 1, 2 and 5
/// encodes per submit.
#[test]
fn spec_4_1_4_d19_identical_list_twice_in_a_row() {
    let Some(ctx) = ctx("spec_4_1_4_d19_identical_list_twice_in_a_row") else {
        return;
    };
    for group in [1, 2, 5] {
        run_sequence(ctx, &STD, group, true);
    }
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): a long run of small lists (N = 1..=7 cycling,
/// each with its own colours so no encode is identical to the previous one) with 8 encodes per
/// submit pushes more instances through the persistent ring than its capacity, so the ring
/// wraps; every image stays analytically exact and the margin stays clear.
#[test]
fn spec_4_1_4_d19_ring_wraps_with_small_lists() {
    let Some(ctx) = ctx("spec_4_1_4_d19_ring_wraps_with_small_lists") else {
        return;
    };
    let l = TINY;
    let mut r = renderer(ctx, &l);
    let mut pushed = 0usize;
    let mut step = 0u32;
    while pushed < 40_000 {
        let start = step;
        let lists: Vec<LcdDrawList> = (0..8)
            .map(|k| list(&l, 1 + ((start + k) % 7) as usize, start + k))
            .collect();
        let refs: Vec<Option<&LcdDrawList>> = lists.iter().map(Some).collect();
        let imgs = render_group(ctx, &mut r, &l, &refs);
        for (k, (img, ls)) in imgs.iter().zip(&lists).enumerate() {
            let n = ls.items.len();
            pushed += n + 2;
            let what = format!("wrap step {} N={n}", start + k as u32);
            assert_image(img, &expected(&l, Some(n), start + k as u32), &l, &what);
            assert_margin_is_clear(img, &l, &what);
        }
        step += 8;
    }
    let (slots, cap) = r.buffer_stats();
    println!("[kp183] wrap: pushed {pushed} instances, buffer_stats = ({slots}, {cap})");
    assert!(
        pushed > cap,
        "the run must exceed the ring capacity ({cap}) for the ring to wrap"
    );
}

// ---------------------------------------------------------------------------------------
// Deliverable 3: more than 4 096 quads in one draw list
// ---------------------------------------------------------------------------------------

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): one draw list of 4 200 small quads on a grid
/// (4 202 instances with letterbox and background, above the 4 096-instance ring limit, so the
/// compositor uses its separate per-encode buffer). At least 20 quads spread over the grid,
/// including the first and last, are asserted analytically; the whole image equals the analytic
/// one byte for byte; and the grid then still renders correctly after a small list, after an
/// identical repeat, and within a group of several encodes.
#[test]
fn spec_4_1_4_d19_more_than_4096_quads() {
    let Some(ctx) = ctx("spec_4_1_4_d19_more_than_4096_quads") else {
        return;
    };
    const BIG: usize = 4_200;
    let l = DENSE;
    let big = list(&l, BIG, 31);
    let small = list(&l, 3, 32);
    let mut r = renderer(ctx, &l);
    let size = l.target();

    let img = render_group(ctx, &mut r, &l, &[Some(&big)]).remove(0);
    // A sample of quads: first, last and 22 spread between (stride 191 is coprime to 4 200).
    let mut sample: Vec<usize> = vec![0, BIG - 1];
    sample.extend((1..=22).map(|k| (k * 191) % BIG));
    assert!(sample.len() >= 20);
    for &i in &sample {
        let q = l.rect(i);
        for y in q[1]..q[3] {
            for x in q[0]..q[2] {
                let o = (((MARGIN + y) * size + MARGIN + x) * 4) as usize;
                assert_eq!(&img[o..o + 4], &colour(31, i), "quad {i} pixel ({x}, {y})");
            }
        }
        // The gap just right of the quad is the background (the grid pitch leaves 1 px).
        let o = (((MARGIN + q[1]) * size + MARGIN + q[2]) * 4) as usize;
        assert_eq!(&img[o..o + 3], &BACKGROUND, "quad {i} right gap");
    }
    assert_image(&img, &expected(&l, Some(BIG), 31), &l, "4200 quads first");
    assert_margin_is_clear(&img, &l, "4200 quads first");
    assert_eq!(&img[0..4], &CLEAR, "top-left corner");

    // Small list after the big one (ring storage back in use), then the big one again.
    let img = render_group(ctx, &mut r, &l, &[Some(&small)]).remove(0);
    assert_image(&img, &expected(&l, Some(3), 32), &l, "small after big");
    let img = render_group(ctx, &mut r, &l, &[Some(&big)]).remove(0);
    assert_image(&img, &expected(&l, Some(BIG), 31), &l, "big again");
    // Identical big list twice in a row, then big and small in one submit.
    let imgs = render_group(ctx, &mut r, &l, &[Some(&big), Some(&big)]);
    for (k, img) in imgs.iter().enumerate() {
        assert_image(img, &expected(&l, Some(BIG), 31), &l, &format!("pair {k}"));
    }
    let imgs = render_group(ctx, &mut r, &l, &[Some(&small), Some(&big), Some(&small)]);
    assert_image(&imgs[0], &expected(&l, Some(3), 32), &l, "mixed 0");
    assert_image(&imgs[1], &expected(&l, Some(BIG), 31), &l, "mixed 1");
    assert_image(&imgs[2], &expected(&l, Some(3), 32), &l, "mixed 2");
}

/// SPEC §4 Subphase 1.4 deliverable 1, D19 (#430): the boundary around the ring limit: lists of
/// 4 093 to 4 097 items (4 095 to 4 099 instances with the two framing quads) render exactly.
#[test]
fn spec_4_1_4_d19_counts_around_the_ring_limit() {
    let Some(ctx) = ctx("spec_4_1_4_d19_counts_around_the_ring_limit") else {
        return;
    };
    let l = DENSE;
    let mut r = renderer(ctx, &l);
    for n in 4_093..=4_097usize {
        let ls = list(&l, n, n as u32);
        let img = render_group(ctx, &mut r, &l, &[Some(&ls)]).remove(0);
        assert_image(
            &img,
            &expected(&l, Some(n), n as u32),
            &l,
            &format!("N={n}"),
        );
        assert_margin_is_clear(&img, &l, &format!("N={n}"));
    }
}
