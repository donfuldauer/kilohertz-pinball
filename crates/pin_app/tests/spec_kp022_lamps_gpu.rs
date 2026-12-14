//! KP-022 / #102 Independent Tester GPU spec tests: lamp, GI and flasher
//! point lights and the ball reflection of a lit insert through the app's
//! `TableRenderer` (REQ-VIS-004, docs/SPEC.md §7.4).
//!
//! Acceptance criteria tested here:
//! * "The floor near a lamp brightens by the analytic I/(πd²) ratio."
//! * "A chrome ball beside a lit red insert shows red in the analytic
//!   reflection region through the table renderer."
//!
//! Image checks are analytic first (D30a): pixel positions come from the
//! renderer's camera projection, and every expectation is a closed form
//! (Lambert irradiance with the documented range window, first-order lamp
//! warm-up, mirror-reflection geometry). No golden snapshot. Every asserted
//! image is saved under `<target dir>/images/spec/kp022_*.png`.
//!
//! The target is `Rgba8Unorm` with `PostConfig::neutral()` (exposure 1, no
//! bloom, no blur, linear clamp, no AA): the 8-bit value is the linear
//! radiance times 255, clamped, so `v / 255` decodes it.
//!
//! The room lights (key light, ambient) are identical between each lit and
//! unlit render, so lit-minus-unlit isolates the lamp (REQ-VIEW-004).
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips); `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

mod spec_kp022_support;

use pin_app::orchestrator::{
    FLASHER_DEFAULT_RANGE_M, FLASHER_LIGHT_INTENSITY, GI_LIGHT_INTENSITY, GI_LIGHT_RANGE_M,
    INSERT_LIGHT_INTENSITY, INSERT_LIGHT_RANGE_M, LampSource, TableRenderOptions, TableRenderer,
    TableVisuals, VisualMesh,
};
use pin_core::schema::table::LampKind;
use pin_core::snapshot::{BallState, FrameStateSnapshot, MAX_LAMPS};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_render::pbr::{MaterialKind, MaterialParams, model_view_proj};
use pin_render::post::PostConfig;
use proptest::prelude::*;
use spec_kp022_support::{IDENTITY, lin, mean_rgb, px_diff, quad, save, visuals};
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

/// Albedo of the matte floor quad in the light tests. The room key and
/// ambient light alone bring a Lambert floor to about 1.7 x its albedo
/// (measured: albedo 0.5 reads 0.86), so 0.15 keeps unlit plus lamp below
/// clipping.
const ALBEDO: f32 = 0.15;

/// Ball radius (default profile), m.
const BALL_R: f64 = 0.0135;

fn gpu() -> &'static GpuContext {
    // One context per test binary (lavapipe and many devices).
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("spec_kp022_lamps_gpu"))
        .as_ref()
        .expect(
            "spec_kp022_lamps_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

fn renderer(v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        v,
        TableRenderOptions {
            post: PostConfig::neutral(),
            ..TableRenderOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn render(r: &mut TableRenderer, s: &FrameStateSnapshot) -> RgbaImage {
    r.render_to_image(gpu(), &[], s)
        .unwrap_or_else(|e| panic!("render_to_image: {e:?}"))
}

// ---------------------------------------------------------------- maths

fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for r in 0..4 {
        o[r] = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

fn room_point(m: &Mat4, p: [f64; 3]) -> [f32; 3] {
    let o = apply(m, p);
    [o[0] as f32, o[1] as f32, o[2] as f32]
}

fn room_dir(m: &Mat4, d: [f64; 3]) -> [f32; 3] {
    let mut o = [0.0f32; 3];
    for r in 0..3 {
        o[r] = (f64::from(m[0][r]) * d[0] + f64::from(m[1][r]) * d[1] + f64::from(m[2][r]) * d[2])
            as f32;
    }
    o
}

/// A camera looking straight down the table normal from `height` above the
/// table-frame point `c` (set through the room-frame `set_camera`).
fn top_down(r: &mut TableRenderer, c: [f64; 3], height: f64, fov_deg: f32) {
    let m = r.room_from_table();
    let eye = room_point(&m, [c[0], c[1], c[2] + height]);
    let target = room_point(&m, c);
    let up = room_dir(&m, [0.0, 1.0, 0.0]);
    let (w, h) = r.size();
    r.set_camera(PbrCamera::look_at(
        eye,
        target,
        up,
        fov_deg.to_radians(),
        w as f32 / h as f32,
        0.005,
        30.0,
    ));
}

/// The pixel (x right, y down) of a table-frame point.
fn project(r: &TableRenderer, p: [f64; 3]) -> [f64; 2] {
    let m = model_view_proj(r.camera(), &IDENTITY);
    let c = apply(&m, p);
    assert!(c[3] > 0.0, "point behind the camera");
    let (w, h) = r.size();
    [
        (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
        (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
    ]
}

/// The documented range window `(1 − (d/range)⁴)²`, clamped.
fn window(d: f64, range: f64) -> f64 {
    let x = (d / range).powi(4);
    (1.0 - x).clamp(0.0, 1.0).powi(2)
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm(a: [f64; 3]) -> [f64; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

// ---------------------------------------------------------------- scenes

/// Playfield quad centre (table frame) used by the light tests.
const PF: [f64; 3] = [0.26, 0.5, 0.0];

/// A matte playfield quad: a pure Lambert surface (no specular, no clear
/// coat) of albedo `albedo`, half size `half` m, centred on `PF`.
fn floor(albedo: f32, half: f32) -> VisualMesh {
    quad(
        "kp022_floor",
        [PF[0] as f32, PF[1] as f32],
        half,
        half,
        0.0,
        MaterialParams::lambert([albedo; 3]),
        None,
    )
}

fn source(kind: LampKind, at: [f64; 3], color: [f32; 3], radius_m: Option<f32>) -> LampSource {
    LampSource {
        lamp: 0,
        kind,
        position: [at[0] as f32, at[1] as f32, at[2] as f32],
        color,
        radius_m,
        incandescent: false,
    }
}

fn snap(tick: u64, level: f32) -> FrameStateSnapshot {
    let mut s = FrameStateSnapshot {
        tick,
        ..FrameStateSnapshot::default()
    };
    s.lamps[0] = level;
    s.gi = [1.0, 1.0, 1.0, 1.0];
    s
}

/// Renders the lamp lit (tick 0 then tick 200, level 1) and unlit
/// (tick 400, level 0: the LED level has long decayed) with one renderer.
fn lit_unlit(r: &mut TableRenderer, gi: [f32; 4]) -> (RgbaImage, RgbaImage) {
    let mut s = snap(0, 1.0);
    s.gi = gi;
    render(r, &s);
    s.tick = 200;
    let lit = render(r, &s);
    s.tick = 400;
    s.lamps[0] = 0.0;
    render(r, &s);
    s.tick = 600;
    let unlit = render(r, &s);
    (lit, unlit)
}

const SIZE: (u32, u32) = (256, 256);

/// The lit-minus-unlit linear delta and the lit value at the pixel under
/// the table-frame point `p` (mean of a 3x3 pixel patch).
fn delta_at(
    r: &TableRenderer,
    lit: &RgbaImage,
    unlit: &RgbaImage,
    p: [f64; 3],
) -> ([f64; 3], [f64; 3]) {
    let q = project(r, p);
    let a = mean_rgb(lit, q[0], q[1], 1.0);
    let b = mean_rgb(unlit, q[0], q[1], 1.0);
    ([a[0] - b[0], a[1] - b[1], a[2] - b[2]], a)
}

// ------------------------------------------------- acceptance 2: I/(pi d^2)

/// The floor-under-the-lamp measurement at height `h` for one source.
fn floor_delta(
    kind: LampKind,
    h: f64,
    color: [f32; 3],
    radius_m: Option<f32>,
    albedo: f32,
    tag: &str,
) -> [f64; 3] {
    let mut v = visuals(vec![floor(albedo, 0.3)]);
    v.lamp_sources = vec![source(kind, [PF[0], PF[1], h], color, radius_m)];
    let mut r = renderer(&v, SIZE);
    top_down(&mut r, PF, 0.5, 30.0);
    let (lit, unlit) = lit_unlit(&mut r, [1.0, 1.0, 1.0, 1.0]);
    save(&lit, &format!("floor_{tag}_lit"));
    save(&unlit, &format!("floor_{tag}_unlit"));
    let (d, l) = delta_at(&r, &lit, &unlit, PF);
    for k in 0..3 {
        assert!(
            l[k] < lin(250),
            "{tag}: the lit value {l:?} clips (8-bit 250 or more); the I/(pi d^2) check needs it below 1"
        );
    }
    println!("{tag}: h {h} m, lit {l:?}, delta {d:?}");
    d
}

/// REQ-VIS-004 acceptance "The floor near a lamp brightens by the analytic
/// I/(πd²) ratio": the radiance delta under the lamp at h1 and h2 is in the
/// ratio (h2/h1)² (windows included) within 10 %, and its absolute value is
/// albedo · colour · I · window / (π h²).
///
/// Absolute tolerance: 6 % relative + 2/255. The floor is a pure Lambert
/// material (`MaterialParams::lambert`: specular 0, no clear coat), so there
/// is no specular or clear-coat term to allow for; what remains is the 8-bit
/// quantisation of lit and unlit (±0.5/255 each, so ±1/255 on the delta,
/// doubled for safety), the 3x3 patch spanning ±1.6 mm off the axis (cos³
/// falloff under 1 % at the lowest height), and the half-float HDR target
/// precision (under 0.1 %); 6 % leaves headroom for those without
/// accepting a wrong law (the next power of d differs by >30 % here).
#[test]
fn req_vis_004_floor_brightens_by_i_over_pi_d_squared() {
    let albedo = ALBEDO;
    // (kind, intensity, range, radius_m, h1). h1 is chosen so the delta at
    // h1 is about 0.3 (below clipping on the room-lit floor); h2 = 1.6 h1;
    // both at most half the range.
    let cases = [
        (
            LampKind::Insert,
            f64::from(INSERT_LIGHT_INTENSITY),
            f64::from(INSERT_LIGHT_RANGE_M),
            None,
        ),
        (
            LampKind::Flasher,
            f64::from(FLASHER_LIGHT_INTENSITY),
            0.6,
            Some(0.6f32),
        ),
    ];
    for (kind, i, range, radius) in cases {
        let h1 = (f64::from(albedo) * i / (std::f64::consts::PI * 0.3)).sqrt();
        let h2 = 1.6 * h1;
        assert!(
            h2 <= 0.5 * range,
            "{kind:?}: h2 {h2} beyond half the range {range}"
        );
        let tag = format!("{kind:?}").to_lowercase();
        let d1 = floor_delta(kind, h1, [1.0; 3], radius, albedo, &format!("{tag}_h1"));
        let d2 = floor_delta(kind, h2, [1.0; 3], radius, albedo, &format!("{tag}_h2"));
        let want_ratio = (h2 / h1).powi(2) * window(h1, range) / window(h2, range);
        for k in 0..3 {
            let ratio = d1[k] / d2[k];
            println!(
                "{tag}: ch {k}: d1 {:.4} d2 {:.4} ratio {ratio:.4} want {want_ratio:.4}",
                d1[k], d2[k]
            );
            assert!(
                (ratio / want_ratio - 1.0).abs() <= 0.10,
                "{tag}: delta ratio {ratio:.4} (h1 {h1:.4}, h2 {h2:.4}), want (h2/h1)^2 = {want_ratio:.4} within 10 %"
            );
            for (d, h) in [(d1[k], h1), (d2[k], h2)] {
                let want =
                    f64::from(albedo) * i * window(h, range) / (std::f64::consts::PI * h * h);
                assert!(
                    (d - want).abs() <= 0.06 * want + 2.0 / 255.0,
                    "{tag}: delta {d:.4} at h {h:.4}, want albedo I w/(pi h^2) = {want:.4}"
                );
            }
        }
        // A coloured lamp: each channel follows its colour.
        let c = [1.0f32, 0.5, 0.25];
        let dc = floor_delta(kind, h1, c, radius, albedo, &format!("{tag}_coloured"));
        for k in 0..3 {
            let want = f64::from(albedo) * f64::from(c[k]) * i * window(h1, range)
                / (std::f64::consts::PI * h1 * h1);
            assert!(
                (dc[k] - want).abs() <= 0.06 * want + 2.0 / 255.0,
                "{tag} coloured: channel {k} delta {:.4}, want {want:.4}",
                dc[k]
            );
        }
    }
}

// ------------------------------------------------------------- warm-up

/// The lit-region (pixel under the lamp) delta over `unlit` after rendering
/// `seq` (tick, level) in order on one fresh renderer; one value per render.
fn level_series(incandescent: bool, seq: &[(u64, f32)], tag: &str) -> (Vec<f64>, RgbaImage) {
    let h = (f64::from(ALBEDO) * f64::from(INSERT_LIGHT_INTENSITY) / (std::f64::consts::PI * 0.3))
        .sqrt();
    let mut v = visuals(vec![floor(ALBEDO, 0.3)]);
    let mut s0 = source(LampKind::Insert, [PF[0], PF[1], h], [1.0; 3], None);
    s0.incandescent = incandescent;
    v.lamp_sources = vec![s0];
    // The unlit reference from its own renderer (level 0 throughout).
    let mut u = renderer(&v, SIZE);
    top_down(&mut u, PF, 0.5, 30.0);
    render(&mut u, &snap(0, 0.0));
    let unlit = render(&mut u, &snap(100, 0.0));
    let mut r = renderer(&v, SIZE);
    top_down(&mut r, PF, 0.5, 30.0);
    let mut out = Vec::new();
    for &(tick, level) in seq {
        let img = render(&mut r, &snap(tick, level));
        save(&img, &format!("warmup_{tag}_t{tick}_l{level}"));
        let (d, _) = delta_at(&r, &img, &unlit, PF);
        out.push((d[0] + d[1] + d[2]) / 3.0);
    }
    (out, unlit)
}

/// REQ-VIS-004 lamp warm-up: an incandescent lamp follows a first-order
/// response with τ = 4.5 ms (below 50 % at 1 ms, within 2 % at 100 ms,
/// monotonic); an LED (τ = 0.25 ms) is above 90 % by 5 ms.
#[test]
fn req_vis_004_incandescent_lamp_warms_up() {
    let ticks = [1u64, 5, 20, 100];
    let mut seq = vec![(0u64, 1.0f32)];
    seq.extend(ticks.iter().map(|&t| (t, 1.0)));
    seq.push((1000, 1.0)); // steady state
    let (d, _) = level_series(true, &seq, "incandescent");
    let ss = d[seq.len() - 1];
    println!("incandescent deltas {d:?} (steady {ss:.4})");
    assert!(ss > 0.15, "steady-state delta {ss} too small to measure");
    let f: Vec<f64> = d[1..=ticks.len()].iter().map(|x| x / ss).collect();
    for w in f.windows(2) {
        assert!(w[1] > w[0], "warm-up not monotonic: {f:?}");
    }
    assert!(
        f[0] < 0.5,
        "incandescent at 1 ms is {:.3} of steady state (want < 0.5)",
        f[0]
    );
    assert!(
        (f[3] - 1.0).abs() <= 0.02,
        "incandescent at 100 ms is {:.3} of steady state",
        f[3]
    );
    // The first-order law 1 - exp(-t / 4.5 ms) (the level is linear in the
    // light, so the delta fraction is the level), within 0.05 absolute.
    for (k, &t) in ticks.iter().enumerate() {
        let want = 1.0 - (-(t as f64) / 4.5).exp();
        assert!(
            (f[k] - want).abs() <= 0.05,
            "incandescent at {t} ms: {:.3}, first order with tau 4.5 ms gives {want:.3}",
            f[k]
        );
    }
}

#[test]
fn req_vis_004_led_lamp_is_fast() {
    let (d, _) = level_series(false, &[(0, 1.0), (5, 1.0), (1000, 1.0)], "led");
    let f = d[1] / d[2];
    println!("led deltas {d:?}: {f:.3} at 5 ms");
    assert!(d[2] > 0.15, "steady-state delta {} too small", d[2]);
    assert!(
        f > 0.9,
        "LED at 5 ms is {f:.3} of steady state (want > 0.9)"
    );
}

/// REQ-VIS-004: a tick going backwards snaps the level to the commanded
/// value, both ways.
#[test]
fn req_vis_004_backwards_tick_snaps_the_lamp_level() {
    for incandescent in [true, false] {
        // Lit steady, then commanded 0 at an earlier tick: dark at once.
        let (d, _) = level_series(
            incandescent,
            &[(0, 1.0), (1000, 1.0), (500, 0.0)],
            &format!("snap_off_{incandescent}"),
        );
        println!("snap off ({incandescent}): {d:?}");
        assert!(d[1] > 0.15, "not lit before the backwards tick: {d:?}");
        assert!(
            d[2].abs() <= 1.0 / 255.0,
            "backwards tick to level 0 not dark at once: {d:?}"
        );
        // Dark steady, then commanded 1 at an earlier tick: full at once.
        let (d, _) = level_series(
            incandescent,
            &[(0, 0.0), (1000, 0.0), (10, 1.0), (2000, 1.0)],
            &format!("snap_on_{incandescent}"),
        );
        println!("snap on ({incandescent}): {d:?}");
        assert!(d[1].abs() <= 1.0 / 255.0, "not dark before: {d:?}");
        assert!(
            (d[2] - d[3]).abs() <= 2.0 / 255.0,
            "backwards tick to level 1 not at full level at once: {d:?}"
        );
    }
}

// ------------------------------------------------------- GI and flashers

/// Pixels of `a` and `b` at table-frame points of the floor plane at
/// planar distance `rho` from `c` (`n` points around the circle): the
/// largest per-channel 8-bit difference.
fn ring_max_diff(
    r: &TableRenderer,
    a: &RgbaImage,
    b: &RgbaImage,
    c: [f64; 3],
    rho: f64,
    n: usize,
) -> u8 {
    (0..n)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            let q = project(r, [c[0] + rho * t.cos(), c[1] + rho * t.sin(), 0.0]);
            px_diff(a, b, q[0].round() as u32, q[1].round() as u32)
        })
        .max()
        .unwrap()
}

/// Mean lit-minus-unlit (linear, per channel) on the ring of radius `rho`.
fn ring_delta(
    r: &TableRenderer,
    lit: &RgbaImage,
    unlit: &RgbaImage,
    c: [f64; 3],
    rho: f64,
    n: usize,
) -> [f64; 3] {
    let mut acc = [0.0f64; 3];
    for k in 0..n {
        let t = std::f64::consts::TAU * k as f64 / n as f64;
        let q = project(r, [c[0] + rho * t.cos(), c[1] + rho * t.sin(), 0.0]);
        let (x, y) = (q[0].round() as u32, q[1].round() as u32);
        let (p, u) = (lit.pixel(x, y), unlit.pixel(x, y));
        for j in 0..3 {
            acc[j] += lin(p[j]) - lin(u[j]);
        }
    }
    acc.map(|a| a / n as f64)
}

/// REQ-VIS-004 "GI lamps along the playfield edges": a GI source lights the
/// playfield only through the snapshot GI tint (gi.rgb · gi.a).
#[test]
fn req_vis_004_gi_light_follows_the_gi_tint() {
    // The delta at gi = [1, 0, 0, 1] is about 0.3 at this height.
    let h =
        (f64::from(ALBEDO) * f64::from(GI_LIGHT_INTENSITY) / (std::f64::consts::PI * 0.3)).sqrt();
    let mut v = visuals(vec![floor(ALBEDO, 0.3)]);
    let mut gi = source(LampKind::Gi, [PF[0], PF[1], h], [1.0; 3], None);
    gi.incandescent = true;
    v.lamp_sources = vec![gi];
    let run = |tint: [f32; 4], tag: &str| {
        let mut r = renderer(&v, SIZE);
        top_down(&mut r, PF, 0.5, 30.0);
        let (lit, unlit) = lit_unlit(&mut r, tint);
        save(&lit, &format!("gi_{tag}_lit"));
        save(&unlit, &format!("gi_{tag}_unlit"));
        (r, lit, unlit)
    };
    // GI tint off: the lit render equals the unlit one on the playfield.
    let (r, lit, unlit) = run([0.0, 0.0, 0.0, 0.0], "off");
    let pf0 = project(&r, [PF[0] - 0.12, PF[1] - 0.12, 0.0]);
    let pf1 = project(&r, [PF[0] + 0.12, PF[1] + 0.12, 0.0]);
    let (x0, x1) = (pf0[0].min(pf1[0]) as u32, pf0[0].max(pf1[0]) as u32);
    let (y0, y1) = (pf0[1].min(pf1[1]) as u32, pf0[1].max(pf1[1]) as u32);
    let mut worst = 0u8;
    for y in y0..=y1 {
        for x in x0..=x1 {
            worst = worst.max(px_diff(&lit, &unlit, x, y));
        }
    }
    println!("gi off: max playfield difference {worst}/255");
    assert!(
        worst <= 1,
        "gi = 0 but the GI light changed the playfield by {worst}/255"
    );

    // Red tint: red only, and doubling gi.a doubles the delta.
    let (r, lit, unlit) = run([1.0, 0.0, 0.0, 1.0], "red");
    let (d1, l1) = delta_at(&r, &lit, &unlit, PF);
    let (_, lit_h, unlit_h) = run([1.0, 0.0, 0.0, 0.5], "red_half");
    let (dh, _) = delta_at(&r, &lit_h, &unlit_h, PF);
    let want =
        f64::from(ALBEDO) * f64::from(GI_LIGHT_INTENSITY) * window(h, f64::from(GI_LIGHT_RANGE_M))
            / (std::f64::consts::PI * h * h);
    println!("gi red: delta {d1:?} (lit {l1:?}), half {dh:?}, analytic red {want:.4}");
    assert!(l1[0] < lin(250), "gi red clips: {l1:?}");
    assert!(d1[0] > 10.0 / 255.0, "gi red: no red gained ({d1:?})");
    assert!(
        d1[1].abs() <= 1.0 / 255.0 && d1[2].abs() <= 1.0 / 255.0,
        "gi red: green/blue changed ({d1:?})"
    );
    let ratio = d1[0] / dh[0];
    assert!(
        (ratio / 2.0 - 1.0).abs() <= 0.10,
        "doubling gi.a: delta ratio {ratio:.4}, want 2 within 10 %"
    );
}

/// REQ-VIS-004 "flashers that light their surroundings": a flasher reaches
/// `radius_m` (or FLASHER_DEFAULT_RANGE_M) and no further.
#[test]
fn req_vis_004_flasher_reach_follows_its_radius() {
    let h = 0.02;
    for (radius, reach) in [
        (Some(0.1f32), 0.1f64),
        (None, f64::from(FLASHER_DEFAULT_RANGE_M)),
    ] {
        let mut v = visuals(vec![floor(0.5, 0.45)]);
        let mut f = source(LampKind::Flasher, [PF[0], PF[1], h], [1.0; 3], radius);
        f.incandescent = true;
        v.lamp_sources = vec![f];
        let mut r = renderer(&v, (320, 320));
        top_down(&mut r, PF, 1.0, 50.0);
        let (lit, unlit) = lit_unlit(&mut r, [1.0; 4]);
        let tag = format!(
            "flasher_{}",
            radius.map_or("default".into(), |x| format!("{x}"))
        );
        save(&lit, &format!("{tag}_lit"));
        save(&unlit, &format!("{tag}_unlit"));
        // Pixel footprint about 2.9 mm: rings 1 cm beyond the reach.
        let mut rho = reach + 0.01;
        while rho < 0.42 {
            let d = ring_max_diff(&r, &lit, &unlit, PF, rho, 64);
            assert!(
                d <= 1,
                "{tag}: {d}/255 change at {rho:.3} m beyond the reach {reach} m"
            );
            rho += 0.01;
        }
        // Within 0.05 m: brighter.
        for rho in [0.0, 0.02, 0.04, 0.05] {
            let d = ring_delta(&r, &lit, &unlit, PF, rho, 32);
            println!("{tag}: ring {rho} m delta {d:?}");
            assert!(
                d.iter().all(|c| *c > 3.0 / 255.0),
                "{tag}: not brighter at {rho} m: {d:?}"
            );
        }
        if radius.is_none() {
            // The default reach is beyond 0.1 m: still lit at 0.15 m.
            let d = ring_delta(&r, &lit, &unlit, PF, 0.15, 64);
            let dist = (0.15f64 * 0.15 + h * h).sqrt();
            let want = 0.5 * f64::from(FLASHER_LIGHT_INTENSITY) * (h / dist) * window(dist, reach)
                / (std::f64::consts::PI * dist * dist);
            println!("{tag}: ring 0.15 m delta {d:?}, analytic {want:.4}");
            // The off-axis value follows albedo · I · cosθ · window / (π d²)
            // with the default range (15 % + 2/255: the ring samples single
            // pixels, each ±1.5 mm off the ring).
            for c in d {
                assert!(
                    (c - want).abs() <= 0.15 * want + 2.0 / 255.0,
                    "{tag}: ring 0.15 m delta {c:.4}, want {want:.4} with range {reach} m"
                );
            }
            assert!(
                d.iter().all(|c| *c > 3.0 / 255.0),
                "{tag}: default reach not beyond 0.1 m: {d:?}"
            );
        }
    }
}

// --------------------------------- acceptance 1: chrome ball beside an insert

/// The sphere point (table frame) whose normal bisects the directions to
/// `eye` and to `target` (mirror reflection of `target` seen from `eye`).
fn reflection_point(c: [f64; 3], eye: [f64; 3], target: [f64; 3]) -> [f64; 3] {
    let mut n = norm(sub(target, c));
    for _ in 0..200 {
        let p = [
            c[0] + BALL_R * n[0],
            c[1] + BALL_R * n[1],
            c[2] + BALL_R * n[2],
        ];
        let v = norm(sub(eye, p));
        let l = norm(sub(target, p));
        n = norm([v[0] + l[0], v[1] + l[1], v[2] + l[2]]);
    }
    [
        c[0] + BALL_R * n[0],
        c[1] + BALL_R * n[1],
        c[2] + BALL_R * n[2],
    ]
}

/// Mean linear RGB of the analytic reflection region (a square of about
/// 10 % of the projected ball radius around the reflection point) after 4
/// renders of the same snapshot (probe refresh: 2 captures per frame).
fn ball_region(color: [f32; 3], level: f32, offset: [f64; 2], tag: &str) -> [f64; 3] {
    let insert_c = [PF[0], PF[1], 0.0];
    let ball = [PF[0] + offset[0], PF[1] + offset[1], BALL_R];
    // A neutral (white) insert of the light-insert kind: its red or green
    // comes from its lamp, so an unlit insert is not coloured.
    let insert_mat = MaterialParams {
        base_color: [0.1, 0.1, 0.1, 1.0],
        ..MaterialKind::LightInsert.params()
    };
    let mut v = visuals(vec![
        floor(0.05, 0.3),
        quad(
            "kp022_insert",
            [insert_c[0] as f32, insert_c[1] as f32],
            0.012,
            0.012,
            0.0005,
            insert_mat,
            Some(0),
        ),
    ]);
    v.lamp_sources = vec![source(
        LampKind::Insert,
        [insert_c[0], insert_c[1], 0.004],
        color,
        None,
    )];
    let size = (400u32, 400u32);
    let mut r = renderer(&v, size);
    let cam_h = 0.25;
    top_down(&mut r, [ball[0], ball[1], 0.0], cam_h, 30.0);
    let eye = [ball[0], ball[1], cam_h];
    let mut s = snap(0, level);
    s.push_ball(BallState {
        position_m: [ball[0] as f32, ball[1] as f32, ball[2] as f32],
        ..BallState::default()
    });
    render(&mut r, &s);
    s.tick = 200;
    let mut img = render(&mut r, &s);
    for k in 0..4 {
        s.tick = 201 + k;
        img = render(&mut r, &s);
    }
    save(&img, &format!("ball_{tag}"));
    let p = reflection_point(ball, eye, insert_c);
    let q = project(&r, p);
    let cq = project(&r, ball);
    let edge = project(&r, [ball[0] + BALL_R, ball[1], ball[2]]);
    let rad_px = ((edge[0] - cq[0]).powi(2) + (edge[1] - cq[1]).powi(2)).sqrt();
    let half = (0.1 * rad_px).max(1.5);
    let m = mean_rgb(&img, q[0], q[1], half);
    println!(
        "{tag}: ball radius {rad_px:.1} px, reflection point {p:?} -> px {q:?}, window ±{half:.1} px, mean {m:?}"
    );
    m
}

/// REQ-VIS-004 acceptance "A chrome ball beside a lit red insert shows red in
/// the analytic reflection region through the table renderer", for several
/// ball placements; the colour follows the lamp (green too).
///
/// Margin over unlit: the lit red mean must exceed the unlit red mean by at
/// least 10 % of the lit value (the brief's minimum): the lamp, not the room,
/// has to put the red there.
#[test]
fn req_vis_004_chrome_ball_reflects_a_lit_red_insert() {
    for (i, off) in [[0.04, 0.0], [-0.04, 0.0], [0.0, 0.04], [0.0283, -0.0283]]
        .iter()
        .enumerate()
    {
        let red = ball_region([1.0, 0.0, 0.0], 1.0, *off, &format!("red_lit_{i}"));
        let dark = ball_region([1.0, 0.0, 0.0], 0.0, *off, &format!("red_unlit_{i}"));
        let green = ball_region([0.0, 1.0, 0.0], 1.0, *off, &format!("green_lit_{i}"));
        let r_ratio = red[0] / (0.5 * (red[1] + red[2])).max(1e-6);
        let d_ratio = dark[0] / (0.5 * (dark[1] + dark[2])).max(1e-6);
        let g_ratio = green[1] / (0.5 * (green[0] + green[2])).max(1e-6);
        println!(
            "offset {off:?}: red lit {red:?} ratio {r_ratio:.3}; unlit {dark:?} ratio {d_ratio:.3}; \
             green lit {green:?} ratio {g_ratio:.3}"
        );
        assert!(
            r_ratio >= 1.5,
            "offset {off:?}: lit red insert, region R/mean(G,B) = {r_ratio:.3} < 1.5 ({red:?})"
        );
        assert!(
            red[0] - dark[0] >= 0.1 * red[0],
            "offset {off:?}: lit red {:.4} not 10 % above unlit {:.4}",
            red[0],
            dark[0]
        );
        assert!(
            d_ratio < 1.2,
            "offset {off:?}: unlit insert region is red-dominant ({d_ratio:.3}, {dark:?})"
        );
        assert!(
            g_ratio >= 1.5,
            "offset {off:?}: lit green insert, region G/mean(R,B) = {g_ratio:.3} < 1.5 ({green:?})"
        );
        assert!(
            green[1] - dark[1] >= 0.1 * green[1],
            "offset {off:?}: lit green {:.4} not 10 % above unlit {:.4}",
            green[1],
            dark[1]
        );
    }
}

// ------------------------------------------------ baseline and many lamps

/// REQ-VIS-004: with no lamp sources, commanding lamps changes only the
/// emission of lamp-tagged meshes, never the lighting of the rest.
#[test]
fn req_vis_004_no_sources_means_no_lamp_lighting() {
    let insert_mat = MaterialParams {
        base_color: [0.2, 0.2, 0.2, 1.0],
        ..MaterialKind::LightInsert.params()
    };
    let v = visuals(vec![
        floor(ALBEDO, 0.3),
        quad(
            "kp022_insert",
            [PF[0] as f32, PF[1] as f32],
            0.01,
            0.01,
            0.0005,
            insert_mat,
            Some(3),
        ),
    ]);
    assert!(v.lamp_sources.is_empty());
    let shot = |level: f32, gi: [f32; 4]| {
        let mut r = renderer(&v, SIZE);
        top_down(&mut r, PF, 0.5, 30.0);
        let mut s = snap(0, level);
        s.lamps = [level; MAX_LAMPS];
        s.gi = gi;
        s.push_ball(BallState {
            position_m: [(PF[0] + 0.08) as f32, PF[1] as f32, BALL_R as f32],
            ..BallState::default()
        });
        render(&mut r, &s);
        s.tick = 300;
        render(&mut r, &s);
        render(&mut r, &s);
        let img = render(&mut r, &s);
        (r, img)
    };
    for gi in [[1.0, 1.0, 1.0, 1.0], [1.0, 0.2, 0.2, 2.0]] {
        let (r, off) = shot(0.0, gi);
        let (_, on) = shot(1.0, gi);
        save(&off, "nosrc_off");
        save(&on, "nosrc_on");
        // Exclude the insert (±10 mm + 3 px) and the ball (±13.5 mm + 3 px).
        let ins = project(&r, PF);
        let mm = project(&r, [PF[0] + 0.01, PF[1], 0.0])[0] - ins[0];
        let ball = project(&r, [PF[0] + 0.08, PF[1], BALL_R]);
        let bmm = project(&r, [PF[0] + 0.08 + BALL_R, PF[1], BALL_R])[0] - ball[0];
        let mut changed = 0;
        for y in 0..SIZE.1 {
            for x in 0..SIZE.0 {
                let (fx, fy) = (f64::from(x), f64::from(y));
                if ((fx - ins[0]).abs() <= mm + 3.0 && (fy - ins[1]).abs() <= mm + 3.0)
                    || ((fx - ball[0]).powi(2) + (fy - ball[1]).powi(2)).sqrt() <= bmm + 3.0
                {
                    continue;
                }
                if px_diff(&off, &on, x, y) != 0 {
                    changed += 1;
                }
            }
        }
        assert_eq!(
            changed, 0,
            "gi {gi:?}: {changed} pixels outside the insert and the ball changed"
        );
        // The tagged insert itself glows with its lamp.
        let a = mean_rgb(&on, ins[0], ins[1], 2.0);
        let b = mean_rgb(&off, ins[0], ins[1], 2.0);
        assert!(
            a[0] > b[0] + 0.05,
            "the tagged insert does not glow with its lamp: {a:?} vs {b:?}"
        );
    }
}

/// A sane source `k` of `n`: scattered over the playfield, all kinds.
fn sane_source(k: usize, n: usize) -> LampSource {
    let t = k as f64 / n as f64;
    LampSource {
        lamp: k % MAX_LAMPS,
        kind: [LampKind::Insert, LampKind::Gi, LampKind::Flasher][k % 3],
        position: [
            (PF[0] - 0.25 + 0.5 * t) as f32,
            (PF[1] - 0.25 + 0.5 * ((k * 37 % n) as f64 / n as f64)) as f32,
            0.01 + 0.05 * (k % 5) as f32 / 5.0,
        ],
        color: [1.0, 0.5 + 0.5 * (t as f32), 0.3],
        radius_m: if k.is_multiple_of(2) { Some(0.1) } else { None },
        incandescent: k.is_multiple_of(4),
    }
}

/// REQ-VIS-004 / R11: more lamp sources than the light list holds (300)
/// still render, and the lamps show.
#[test]
fn req_vis_004_three_hundred_sources_render() {
    let mut v = visuals(vec![floor(0.5, 0.3)]);
    let none = {
        let mut r = renderer(&v, SIZE);
        top_down(&mut r, PF, 0.5, 30.0);
        let mut s = snap(0, 1.0);
        s.lamps = [1.0; MAX_LAMPS];
        render(&mut r, &s);
        s.tick = 300;
        render(&mut r, &s)
    };
    v.lamp_sources = (0..300).map(|k| sane_source(k, 300)).collect();
    let mut r = renderer(&v, SIZE);
    top_down(&mut r, PF, 0.5, 30.0);
    let mut s = snap(0, 1.0);
    s.lamps = [1.0; MAX_LAMPS];
    render(&mut r, &s);
    s.tick = 300;
    let img = render(&mut r, &s);
    save(&img, "many_sources");
    save(&none, "many_sources_none");
    let mut changed = 0u64;
    let mut darker = 0u64;
    for y in 0..SIZE.1 {
        for x in 0..SIZE.0 {
            let (p, q) = (img.pixel(x, y), none.pixel(x, y));
            if p != q {
                changed += 1;
            }
            if (0..3).any(|k| u16::from(p[k]) + 1 < u16::from(q[k])) {
                darker += 1;
            }
        }
    }
    println!("300 sources: {changed} pixels changed, {darker} darker");
    assert!(
        changed > 100,
        "300 sources did not light the playfield ({changed} pixels changed)"
    );
    assert_eq!(
        darker, 0,
        "300 lamp lights darkened {darker} pixels (a room light was dropped?)"
    );
}

// ----------------------------------------------------- R11 property test

fn hostile_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(f32::MAX),
        Just(-f32::MAX),
        Just(0.0),
        Just(-0.0),
        Just(1e-38),
        -1e6..1e6f32,
        -2.0..2.0f32,
        any::<f32>(),
    ]
}

fn hostile_source() -> impl Strategy<Value = LampSource> {
    (
        prop_oneof![0usize..MAX_LAMPS, MAX_LAMPS..usize::MAX, Just(usize::MAX)],
        prop_oneof![
            Just(LampKind::Insert),
            Just(LampKind::Gi),
            Just(LampKind::Flasher)
        ],
        [hostile_f32(), hostile_f32(), hostile_f32()],
        [hostile_f32(), hostile_f32(), hostile_f32()],
        proptest::option::of(hostile_f32()),
        any::<bool>(),
    )
        .prop_map(
            |(lamp, kind, position, color, radius_m, incandescent)| LampSource {
                lamp,
                kind,
                position,
                color,
                radius_m,
                incandescent,
            },
        )
}

/// A scene (64x64) with a floor and a ball, rendered 3 times at ticks 0,
/// 100, 101 with every lamp commanded `level` and GI `gi`.
fn small_render(sources: Vec<LampSource>, level: f32, gi: [f32; 4]) -> RgbaImage {
    let mut v = visuals(vec![floor(0.5, 0.3)]);
    v.lamp_sources = sources;
    let mut r = renderer(&v, (64, 64));
    top_down(&mut r, PF, 0.5, 40.0);
    let mut s = snap(0, level);
    s.lamps = [level; MAX_LAMPS];
    s.gi = gi;
    s.push_ball(BallState {
        position_m: [PF[0] as f32, PF[1] as f32, BALL_R as f32],
        ..BallState::default()
    });
    render(&mut r, &s);
    s.tick = 100;
    render(&mut r, &s);
    s.tick = 101;
    render(&mut r, &s)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x4b50_3032_325f_6770),
        ..ProptestConfig::default()
    })]

    /// R11 / REQ-VIS-004: arbitrary lamp-source data (NaN, inf, huge,
    /// negative positions, colours and radii; lamp indices beyond
    /// MAX_LAMPS; up to 300 sources; hostile lamp levels and GI tint) never
    /// panics `TableRenderer::new` or `render_to_image`, and never yields
    /// NaN-derived pixels: lights only add light, so no pixel is darker than
    /// the same scene without sources (a NaN light writes black).
    #[test]
    fn req_vis_004_r11_hostile_lamp_sources_never_panic_or_nan(
        sane in proptest::collection::vec(0usize..300, 0..40),
        hostile in proptest::collection::vec(hostile_source(), 0..260),
        level in prop_oneof![Just(1.0f32), Just(f32::NAN), Just(f32::INFINITY), Just(-3.0f32), 0.0..2.0f32],
        gi in [hostile_f32(), hostile_f32(), hostile_f32(), hostile_f32()],
    ) {
        static DEFAULT: OnceLock<RgbaImage> = OnceLock::new();
        let default = DEFAULT.get_or_init(|| small_render(Vec::new(), 1.0, [1.0; 4]));
        // The same scene, level and GI without sources (lights are the only
        // difference).
        let base = small_render(Vec::new(), level, gi);
        let mut sources: Vec<LampSource> = sane.iter().map(|&k| sane_source(k, 300)).collect();
        sources.extend(hostile);
        let img = small_render(sources, level, gi);
        prop_assert_eq!((img.width, img.height), (64, 64));
        prop_assert_eq!(img.pixels.len(), 64 * 64 * 4);
        // NaN shading writes 0: no pixel goes black where the room is lit.
        for (name, im) in [("sources", &img), ("no sources", &base)] {
            let black = (0..64u32)
                .flat_map(|y| (0..64u32).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let (p, q) = (im.pixel(x, y), default.pixel(x, y));
                    p[..3] == [0, 0, 0] && q[..3] != [0, 0, 0]
                })
                .count();
            prop_assert_eq!(black, 0, "{}: {} black (NaN-derived) pixels", name, black);
        }
        let mut darker = 0u32;
        for y in 0..64 {
            for x in 0..64 {
                let (p, q) = (img.pixel(x, y), base.pixel(x, y));
                if (0..3).any(|k| u16::from(p[k]) + 1 < u16::from(q[k])) {
                    darker += 1;
                }
            }
        }
        prop_assert_eq!(darker, 0, "{} pixels darker than the source-free scene (NaN or negative light)", darker);
        prop_assert!(img.pixels.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]), "all-black image");
    }
}
