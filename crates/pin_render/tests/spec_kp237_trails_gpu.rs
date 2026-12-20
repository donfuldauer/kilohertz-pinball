//! Independent spec tests (KP-237, #534): the pixels of the ball trail pass, via
//! `pin_render::trails::render_offscreen` (R12 step (a): analytic pixel assertions, no
//! snapshots).
//!
//! Conventions (from the brief): RGBA8 unorm (not sRGB), tightly packed rows, row 0 = top.
//! The camera built here is a top-down orthographic one over the world square
//! `[0,1] x [0,1]` mapped onto the whole 128 x 128 image (world y up, row 0 = top), with z
//! mapped so that larger z is nearer the camera (depth = (1 - z) / 2, so z in -1..1 gives
//! depth 1..0). A world point (x, y) lands at pixel position (x * 128, (1 - y) * 128) and
//! pixel (col, row) has its centre at ((col + .5) / 128, 1 - (row + .5) / 128).
//!
//! Tolerance: 6/255 per channel on arithmetic expectations; "equals clear" is exact.
//! Without an adapter a test prints a note and passes, unless `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, GpuOptions, require_gpu};
use pin_render::trails::{
    TrailColor, TrailHistory, TrailOccluder, TrailParams, TrailSample, render_offscreen,
};

const N: u32 = 128;
const TOL: i32 = 6;
const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// World y whose pixel row 64 has its centre on the path.
const PATH_Y: f32 = 1.0 - 64.5 / 128.0;
/// Ball radius in world metres (3.84 px).
const RADIUS: f32 = 0.03;

fn new_context() -> Option<GpuContext> {
    match GpuContext::new_headless(&GpuOptions::from_env()) {
        Ok(ctx) => Some(ctx),
        Err(e) => {
            if require_gpu() {
                panic!("PIN_REQUIRE_GPU=1 but no GPU context: {e}");
            }
            println!("SKIP (no GPU adapter, PIN_REQUIRE_GPU not set): {e}");
            None
        }
    }
}

fn gpu() -> Option<&'static GpuContext> {
    static CTX: std::sync::OnceLock<Option<GpuContext>> = std::sync::OnceLock::new();
    CTX.get_or_init(new_context).as_ref()
}

/// Column-major `view_proj[c][r]`, `clip = view_proj * [x, y, z, 1]`.
fn view_proj() -> [[f32; 4]; 4] {
    [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0],
        [0.0, 0.0, -0.5, 0.0],
        [-1.0, -1.0, 0.5, 1.0],
    ]
}

fn fixed(c: [f32; 3], opacity: f32, fade: f32, length_ms: u32) -> TrailParams {
    TrailParams {
        enabled: true,
        length_ms,
        opacity,
        color: TrailColor::Fixed(c),
        fade,
    }
}

fn smp(x: f32, y: f32, layer: u8, tint: [f32; 3]) -> Option<TrailSample> {
    Some(TrailSample {
        position: [x, y, 0.0],
        radius: RADIUS,
        tint,
        layer,
    })
}

fn render(
    ctx: &GpuContext,
    clear: [f32; 4],
    occ: &[TrailOccluder],
    h: &TrailHistory,
    p: &TrailParams,
) -> Vec<u8> {
    let img = render_offscreen(ctx, N, N, clear, &view_proj(), occ, h, p).expect("render");
    assert_eq!(img.len(), (N * N * 4) as usize);
    img
}

fn px(img: &[u8], col: u32, row: u32) -> [u8; 4] {
    let i = ((row * N + col) * 4) as usize;
    [img[i], img[i + 1], img[i + 2], img[i + 3]]
}

fn col_of(x: f32) -> u32 {
    (x * N as f32) as u32
}

fn row_of(y: f32) -> u32 {
    ((1.0 - y) * N as f32) as u32
}

fn near(got: u8, want: f32) -> bool {
    (i32::from(got) - (want * 255.0).round() as i32).abs() <= TOL
}

fn is_color(p: [u8; 4], c: [f32; 3]) -> bool {
    near(p[0], c[0]) && near(p[1], c[1]) && near(p[2], c[2])
}

fn is_red(p: [u8; 4]) -> bool {
    is_color(p, [1.0, 0.0, 0.0])
}

fn red_pixels(img: &[u8]) -> usize {
    (0..N * N).filter(|i| is_red(px(img, i % N, i / N))).count()
}

/// The history of a ball moving along world x from 0.2 to 0.8 at constant `y`: ten points,
/// one every 10 ticks (ticks 10..=100), about 6.7 m/s.
fn line_history(y: f32, tint: [f32; 3]) -> TrailHistory {
    let mut h = TrailHistory::new();
    for i in 0..10u64 {
        let x = 0.2 + 0.6 * i as f32 / 9.0;
        h.record((i + 1) * 10, &[smp(x, y, 0, tint)]);
    }
    h
}

/// Column of the middle of the segment between points `i` and `i + 1` of `line_history`.
fn mid_col(i: usize) -> u32 {
    col_of(0.2 + 0.6 * (i as f32 + 0.5) / 9.0)
}

fn clear_image(ctx: &GpuContext, clear: [f32; 4]) -> Vec<u8> {
    render(
        ctx,
        clear,
        &[],
        &TrailHistory::new(),
        &fixed([1.0; 3], 1.0, 0.0, 250),
    )
}

// ---- 9. scripted path -------------------------------------------------------

/// Distance (in pixels) from the centre of pixel (col, row) to the segment from world
/// (x0, y) to (x1, y).
fn dist_to_segment_px(col: u32, row: u32, x0: f32, x1: f32, y: f32) -> f32 {
    let cx = col as f32 + 0.5;
    let cy = row as f32 + 0.5;
    let sx0 = x0 * N as f32;
    let sx1 = x1 * N as f32;
    let sy = (1.0 - y) * N as f32;
    let qx = cx.clamp(sx0.min(sx1), sx0.max(sx1));
    ((cx - qx).powi(2) + (cy - sy).powi(2)).sqrt()
}

/// Test 9: on-path pixels are red, pixels more than twice the radius away equal the clear
/// image exactly, and moving the path moves the red pixels with it.
#[test]
fn t9_pixels_follow_the_scripted_path() {
    let Some(ctx) = gpu() else { return };
    let base = clear_image(ctx, BLACK);
    let p = fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250);
    let r_px = RADIUS * N as f32;
    for y in [PATH_Y, 0.3, 0.8] {
        let h = line_history(y, [0.5; 3]);
        let img = render(ctx, BLACK, &[], &h, &p);
        let mut red = 0;
        for row in 0..N {
            for col in 0..N {
                let d = dist_to_segment_px(col, row, 0.2, 0.8, y);
                let got = px(&img, col, row);
                if d > 2.0 * r_px + 1.0 {
                    assert_eq!(
                        got,
                        px(&base, col, row),
                        "y={y} ({col},{row}) d={d} must be clear"
                    );
                }
                let xw = (col as f32 + 0.5) / N as f32;
                if d <= r_px - 1.5 && (0.25..=0.75).contains(&xw) {
                    assert!(is_red(got), "y={y} ({col},{row}) d={d}: {got:?}");
                    red += 1;
                }
            }
        }
        assert!(red > 100, "y={y}: a real trail was drawn ({red} px)");
    }
    // Swapping the path moves the red pixels: the row of the other path is clear.
    let img_a = render(ctx, BLACK, &[], &line_history(0.8, [0.5; 3]), &p);
    let img_b = render(ctx, BLACK, &[], &line_history(0.3, [0.5; 3]), &p);
    assert!(is_red(px(&img_a, 64, row_of(0.8))));
    assert_eq!(px(&img_a, 64, row_of(0.3)), px(&base, 64, row_of(0.3)));
    assert!(is_red(px(&img_b, 64, row_of(0.3))));
    assert_eq!(px(&img_b, 64, row_of(0.8)), px(&base, 64, row_of(0.8)));
}

// ---- 10. opacity and arithmetic --------------------------------------------

/// Test 10: straight alpha-over: grey 0.5 under white at opacity 0.5 gives 0.75.
#[test]
fn t10_alpha_over_arithmetic() {
    let Some(ctx) = gpu() else { return };
    let grey = [0.5, 0.5, 0.5, 1.0];
    let h = line_history(PATH_Y, [0.5; 3]);
    let img = render(ctx, grey, &[], &h, &fixed([1.0; 3], 0.5, 0.0, 250));
    for seg in 1..8 {
        for row in 63..=65 {
            let p = px(&img, mid_col(seg), row);
            for c in 0..3 {
                assert!(near(p[c], 0.75), "seg {seg} row {row}: {p:?}");
            }
        }
    }
    // Other opacities follow dst * (1 - a) + src * a.
    for op in [0.2f32, 0.8, 1.0] {
        let img = render(ctx, grey, &[], &h, &fixed([1.0, 0.0, 0.0], op, 0.0, 250));
        let p = px(&img, mid_col(4), 64);
        assert!(near(p[0], 0.5 * (1.0 - op) + op), "opacity {op}: {p:?}");
        assert!(near(p[1], 0.5 * (1.0 - op)), "opacity {op}: {p:?}");
        assert!(near(p[2], 0.5 * (1.0 - op)), "opacity {op}: {p:?}");
    }
}

/// Test 10: opacity 0, trails disabled, an empty history and a single point all give exactly
/// the clear image.
#[test]
fn t10_no_trail_equals_clear_exactly() {
    let Some(ctx) = gpu() else { return };
    let grey = [0.5, 0.5, 0.5, 1.0];
    let base = clear_image(ctx, grey);
    let first = px(&base, 0, 0);
    assert!(near(first[0], 0.5) && near(first[1], 0.5) && near(first[2], 0.5));
    assert!(
        base.chunks_exact(4).all(|p| p == first),
        "clear image is uniform"
    );

    let h = line_history(PATH_Y, [0.5; 3]);
    let mut p = fixed([1.0; 3], 0.0, 0.0, 250);
    assert_eq!(render(ctx, grey, &[], &h, &p), base, "opacity 0");
    p = fixed([1.0; 3], 1.0, 0.0, 250);
    p.enabled = false;
    assert_eq!(render(ctx, grey, &[], &h, &p), base, "disabled");
    p.enabled = true;
    assert_ne!(
        render(ctx, grey, &[], &h, &p),
        base,
        "enabled draws something"
    );

    let mut one = TrailHistory::new();
    one.record(10, &[smp(0.5, 0.5, 0, [1.0; 3])]);
    assert_eq!(render(ctx, grey, &[], &one, &p), base, "single point");
    assert_eq!(
        render(ctx, grey, &[], &TrailHistory::new(), &p),
        base,
        "empty history"
    );
}

// ---- 11. fade ---------------------------------------------------------------

/// A history of 11 points, ticks 10..=110, x from 0.1 to 0.9: with `length_ms` 100 every
/// point is inside the window and the oldest one is at age fraction 1.
fn fade_history() -> TrailHistory {
    let mut h = TrailHistory::new();
    for i in 0..11u64 {
        h.record(
            10 + i * 10,
            &[smp(0.1 + 0.08 * i as f32, PATH_Y, 0, [1.0; 3])],
        );
    }
    h
}

fn fade_mid_col(seg: usize) -> u32 {
    col_of(0.1 + 0.08 * (seg as f32 + 0.5))
}

/// Test 11: with fade 0 the alpha is the same along the trail.
#[test]
fn t11_fade_zero_has_equal_alpha() {
    let Some(ctx) = gpu() else { return };
    let img = render(
        ctx,
        BLACK,
        &[],
        &fade_history(),
        &fixed([1.0, 0.0, 0.0], 0.8, 0.0, 100),
    );
    for seg in 0..10 {
        let p = px(&img, fade_mid_col(seg), 64);
        assert!(near(p[0], 0.8), "seg {seg}: {p:?}");
    }
}

/// Test 11: with fade 1 the alpha runs from `opacity` at the newest end to 0 at the oldest,
/// linearly with the age fraction, and never increases towards the tail.
#[test]
fn t11_fade_one_runs_from_opacity_to_zero() {
    let Some(ctx) = gpu() else { return };
    let img = render(
        ctx,
        BLACK,
        &[],
        &fade_history(),
        &fixed([1.0, 0.0, 0.0], 1.0, 1.0, 100),
    );
    let mut last = -1.0f32;
    for seg in 0..10 {
        let col = fade_mid_col(seg);
        let xc = (col as f32 + 0.5) / N as f32;
        let expect = (xc - 0.1) / 0.8; // newest end 1, oldest end 0
        let got = f32::from(px(&img, col, 64)[0]) / 255.0;
        assert!(
            (got - expect).abs() <= 0.1,
            "seg {seg}: alpha {got} expected {expect}"
        );
        assert!(
            got + 4.0 / 255.0 >= last,
            "seg {seg}: alpha {got} fell below {last}"
        );
        last = got;
    }
    let head = f32::from(px(&img, col_of(0.78), 64)[0]) / 255.0;
    let tail = f32::from(px(&img, col_of(0.22), 64)[0]) / 255.0;
    assert!(
        head > 0.7 && tail < 0.3 && head > tail + 0.4,
        "head {head} tail {tail}"
    );
    // The ribbon also narrows towards the tail (half-width radius * (1 - 0.5 * f)).
    let half_rows = |col: u32| (0..N).filter(|&r| px(&img, col, r)[0] > 40).count();
    assert!(half_rows(col_of(0.78)) >= half_rows(col_of(0.25)));
}

// ---- 12. colour -------------------------------------------------------------

/// Test 12: `BallTint` draws each ball in its own tint, `Fixed` ignores it.
#[test]
fn t12_ball_tint_and_fixed_colour() {
    let Some(ctx) = gpu() else { return };
    let green = [0.0, 1.0, 0.0];
    let blue = [0.0, 0.0, 1.0];
    let mut h = TrailHistory::new();
    for i in 0..10u64 {
        let x = 0.2 + 0.6 * i as f32 / 9.0;
        h.record((i + 1) * 10, &[smp(x, 0.7, 0, green), smp(x, 0.3, 0, blue)]);
    }
    let tint = TrailParams {
        enabled: true,
        length_ms: 250,
        opacity: 1.0,
        color: TrailColor::BallTint,
        fade: 0.0,
    };
    let img = render(ctx, BLACK, &[], &h, &tint);
    let c = mid_col(4);
    assert!(
        is_color(px(&img, c, row_of(0.7)), green),
        "slot 0: {:?}",
        px(&img, c, row_of(0.7))
    );
    assert!(
        is_color(px(&img, c, row_of(0.3)), blue),
        "slot 1: {:?}",
        px(&img, c, row_of(0.3))
    );

    let img = render(ctx, BLACK, &[], &h, &fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250));
    assert!(is_red(px(&img, c, row_of(0.7))), "fixed ignores tint 0");
    assert!(is_red(px(&img, c, row_of(0.3))), "fixed ignores tint 1");
}

// ---- 13. depth test ---------------------------------------------------------

fn blue_box(z0: f32, z1: f32) -> TrailOccluder {
    TrailOccluder {
        min: [0.45, 0.3, z0],
        max: [0.55, 0.7, z1],
        color: [0.0, 0.0, 1.0, 1.0],
    }
}

/// Test 13: an occluder in front of the trail hides the covered part exactly; one behind does
/// not hide it.
#[test]
fn t13_depth_test_against_occluders() {
    let Some(ctx) = gpu() else { return };
    let h = line_history(PATH_Y, [0.5; 3]);
    let p = fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250);
    let front = render(ctx, BLACK, &[blue_box(0.2, 0.4)], &h, &p);
    for row in 50..78 {
        for col in 60..68 {
            assert_eq!(
                px(&front, col, row),
                [0, 0, 255, 255],
                "front box hides ({col},{row})"
            );
        }
    }
    assert!(is_red(px(&front, mid_col(1), 64)), "uncovered path is red");
    assert!(is_red(px(&front, mid_col(7), 64)), "uncovered path is red");

    let behind = render(ctx, BLACK, &[blue_box(-0.4, -0.2)], &h, &p);
    assert!(
        is_red(px(&behind, 64, 64)),
        "trail over a box behind it: {:?}",
        px(&behind, 64, 64)
    );
    assert!(is_red(px(&behind, mid_col(4), 64)));
    assert_eq!(
        px(&behind, 64, 50),
        [0, 0, 255, 255],
        "box behind is still drawn off the path"
    );
}

// ---- 14. hidden ball --------------------------------------------------------

/// Test 14: a ball hidden in a scoop leaves no trail, and reappearing at the same spot gives a
/// single point, so still no streak.
#[test]
fn t14_hidden_ball_draws_no_trail() {
    let Some(ctx) = gpu() else { return };
    let base = clear_image(ctx, BLACK);
    let p = fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250);
    let mut h = TrailHistory::new();
    for i in 0..6u64 {
        h.record(
            (i + 1) * 10,
            &[smp(0.3 + 0.05 * i as f32, 0.5, 0, [1.0; 3])],
        );
    }
    assert_ne!(
        render(ctx, BLACK, &[], &h, &p),
        base,
        "the moving ball has a trail"
    );
    h.record(70, &[None]);
    assert_eq!(
        render(ctx, BLACK, &[], &h, &p),
        base,
        "hidden: no trail pixels"
    );
    h.record(80, &[smp(0.55, 0.5, 0, [1.0; 3])]);
    assert_eq!(
        render(ctx, BLACK, &[], &h, &p),
        base,
        "reappearing: a single point, no streak"
    );
}

// ---- 15. lock re-serve ------------------------------------------------------

/// Test 15: a ball that moves along the left edge, jumps across the table in 10 ms and moves
/// on has trail pixels only along the post-jump path; nothing in the band between.
#[test]
fn t15_teleport_leaves_no_streak() {
    let Some(ctx) = gpu() else { return };
    let base = clear_image(ctx, BLACK);
    let p = fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250);
    let mut h = TrailHistory::new();
    for (i, y) in [0.2f32, 0.25, 0.3, 0.35].iter().enumerate() {
        h.record((i as u64 + 1) * 10, &[smp(0.1, *y, 0, [1.0; 3])]);
    }
    for (i, y) in [0.8f32, 0.75, 0.7, 0.65].iter().enumerate() {
        h.record(50 + i as u64 * 10, &[smp(0.9, *y, 0, [1.0; 3])]);
    }
    let img = render(ctx, BLACK, &[], &h, &p);
    let r_px = RADIUS * N as f32;
    let mut on_new_path = 0;
    for row in 0..N {
        for col in 0..N {
            let got = px(&img, col, row);
            let cx = col as f32 + 0.5;
            let cy = row as f32 + 0.5;
            let qy = cy.clamp((1.0 - 0.8) * N as f32, (1.0 - 0.65) * N as f32);
            let d = ((cx - 0.9 * N as f32).powi(2) + (cy - qy).powi(2)).sqrt();
            if got != px(&base, col, row) {
                assert!(
                    d <= r_px + 2.0,
                    "({col},{row}) drawn {d} px from the post-jump path"
                );
                on_new_path += 1;
            }
            let xw = cx / N as f32;
            if (0.2..=0.8).contains(&xw) {
                assert_eq!(
                    got,
                    px(&base, col, row),
                    "({col},{row}) is in the band between"
                );
            }
        }
    }
    assert!(
        on_new_path > 50,
        "the post-jump trail is drawn ({on_new_path} px)"
    );
    assert!(
        is_red(px(&img, col_of(0.9), row_of(0.775))),
        "post-jump path is red"
    );
    assert_eq!(
        px(&img, col_of(0.1), row_of(0.275)),
        px(&base, col_of(0.1), row_of(0.275)),
        "the pre-jump strip is gone"
    );
}

// ---- 16. length -------------------------------------------------------------

/// Test 16: with the same history, a 50 ms trail is strictly shorter than a 1000 ms one.
#[test]
fn t16_length_changes_the_drawn_length() {
    let Some(ctx) = gpu() else { return };
    let mut h = TrailHistory::new();
    for i in 0..100u64 {
        h.record(
            (i + 1) * 10,
            &[smp(0.05 + 0.9 * i as f32 / 99.0, PATH_Y, 0, [1.0; 3])],
        );
    }
    let mut counts = Vec::new();
    for len in [50u32, 250, 500, 1000] {
        let img = render(ctx, BLACK, &[], &h, &fixed([1.0, 0.0, 0.0], 1.0, 0.0, len));
        counts.push(red_pixels(&img));
    }
    assert!(counts[0] > 0, "even the short trail is drawn: {counts:?}");
    assert!(
        counts[0] < counts[3],
        "50 ms is shorter than 1000 ms: {counts:?}"
    );
    for w in counts.windows(2) {
        assert!(w[0] <= w[1], "longer never draws less: {counts:?}");
    }
}

// ---- 17. per layer ----------------------------------------------------------

/// Test 17: two balls on different layers both draw; one ball changing layer mid-path still
/// draws one continuous trail.
#[test]
fn t17_layers() {
    let Some(ctx) = gpu() else { return };
    let p = fixed([1.0, 0.0, 0.0], 1.0, 0.0, 250);
    let mut h = TrailHistory::new();
    for i in 0..10u64 {
        let x = 0.2 + 0.6 * i as f32 / 9.0;
        h.record(
            (i + 1) * 10,
            &[smp(x, 0.7, 0, [1.0; 3]), smp(x, 0.3, 3, [1.0; 3])],
        );
    }
    let img = render(ctx, BLACK, &[], &h, &p);
    assert!(
        is_red(px(&img, mid_col(4), row_of(0.7))),
        "layer 0 ball draws"
    );
    assert!(
        is_red(px(&img, mid_col(4), row_of(0.3))),
        "layer 3 ball draws"
    );

    let mut h = TrailHistory::new();
    for i in 0..10u64 {
        let x = 0.2 + 0.6 * i as f32 / 9.0;
        h.record(
            (i + 1) * 10,
            &[smp(x, PATH_Y, if i < 5 { 0 } else { 2 }, [1.0; 3])],
        );
    }
    let img = render(ctx, BLACK, &[], &h, &p);
    for col in col_of(0.25)..=col_of(0.75) {
        assert!(
            is_red(px(&img, col, 64)),
            "gap at column {col}: {:?}",
            px(&img, col, 64)
        );
    }
}
