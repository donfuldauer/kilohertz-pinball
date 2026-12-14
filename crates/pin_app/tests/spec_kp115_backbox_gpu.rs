//! #115 KP-034 spec tests (Independent Tester): the backglass and the score
//! display drawn on the 3D backbox (SPEC §7.1 REQ-VIEW-002, REQ-VIEW-003;
//! D30 image-test order, REQ-VIS-003), on a real adapter (gpu-tests; never
//! skips: PIN_REQUIRE_GPU=1, lavapipe in CI).
//!
//! Black-box: the grey box is rendered through the public `TableRenderer`
//! (pinned API: `TableRenderOptions::backbox_displays`,
//! `set_display_content_override`, `backbox_shows_displays`); where the
//! display quad and the translite sheet appear is computed on the CPU from
//! `TableVisuals.cabinet_meshes` and `TableVisuals::room_from_cabinet()`,
//! rasterised with a depth test against the rest of the cabinet (the
//! see-through playfield glass left out), through the camera the frame was
//! rendered with.
//!
//! Neutral post chain (linear tone map, no bloom, blur or AA, exposure 0.5)
//! wherever pixels are compared or decoded (docs/DECISIONS.md "#114 KP-033
//! (tester) — Identity checks with bloom off"; "#115 KP-034 (tester) — …").
//!
//! D30 order: every test asserts on pixels first; the images go to
//! `<CARGO_TARGET_DIR>/images/kp115/` after the analytic checks ran.
#![cfg(feature = "gpu-tests")]

mod spec_kp115_support;

use pin_app::orchestrator::{CameraPreset, DisplayAssets, TableRenderOptions, TableVisuals};
use pin_core::LampId;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::{
    BackglassDesc, BackglassLayer, DisplayContent, DmdFrame, DmdSpec, LayerBlend, LayerLamp,
    RgbaImage, ScoreDisplayConfig, render_dmd_to_image,
};
use pin_render::pbr::math::PbrCamera;
use spec_kp115_support::*;
use std::sync::OnceLock;

/// Fewest visible pixels a backbox quad must cover for its statistics to
/// count.
const MIN_QUAD_PX: usize = 200;

/// The lamp the test translite's lit layer follows: an index no grey-box
/// lamp uses (the table's lamps light the playfield too).
const TEST_LAMP: u16 = 200;

/// The grey box's visuals.
fn grey() -> &'static TableVisuals {
    &greybox().visuals
}

/// The grey box's display assets.
fn assets(v: &TableVisuals) -> &DisplayAssets {
    v.displays
        .as_ref()
        .expect("the grey box has display assets (backglass.toml)")
}

/// The grey box's DMD spec.
fn dmd_spec(v: &TableVisuals) -> DmdSpec {
    match assets(v).score {
        ScoreDisplayConfig::Dmd(s) => s,
        ScoreDisplayConfig::Lcd(_) => panic!("the grey box's score display is a DMD"),
    }
}

/// The three DMD test patterns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pattern {
    /// Every dot at full drive.
    Lit,
    /// Every dot at drive 0.
    Off,
    /// A checkerboard: dots with `x + y` even at full drive.
    Half,
}

fn dmd_frame(spec: DmdSpec, p: Pattern) -> DmdFrame {
    let mut f = DmdFrame::new(spec.width, spec.height);
    for y in 0..spec.height {
        for x in 0..spec.width {
            let on = match p {
                Pattern::Lit => true,
                Pattern::Off => false,
                Pattern::Half => (x + y) % 2 == 0,
            };
            if on {
                f.set(x, y, [255; 3]);
            }
        }
    }
    f
}

/// The Standard preset's camera and the cabinet in the room.
fn standard() -> (PbrCamera, RoomNodes) {
    let v = grey();
    (
        preset_camera(v, CameraPreset::Standard),
        room_cabinet(v).expect("the grey box draws a cabinet (room_from_cabinet is Some)"),
    )
}

/// Renders of the grey box from the Standard camera with the DMD override
/// set to each pattern (neutral post chain, no ball, empty routes), and the
/// display quad's visible pixels.
struct DmdRenders {
    lit: RgbaImage,
    off: RgbaImage,
    half: RgbaImage,
    /// The visible pixels of `cabinet.backbox.display`.
    quad: Region,
    /// Every pixel the display quad's triangles cover (occluded or not).
    quad_all: Region,
}

fn dmd_renders() -> &'static DmdRenders {
    static R: OnceLock<DmdRenders> = OnceLock::new();
    R.get_or_init(|| {
        let ctx = gpu();
        let v = grey();
        let spec = dmd_spec(v);
        let (cam, cab) = standard();
        let mut r = renderer_with(ctx, v, neutral_opts(true));
        r.set_camera(cam);
        let snap = no_ball_snap();
        let mut shot = |p: Pattern| {
            r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(spec, p))));
            render2(ctx, &mut r, &[], &snap)
        };
        let lit = shot(Pattern::Lit);
        let off = shot(Pattern::Off);
        let half = shot(Pattern::Half);
        let (quad, quad_all, _) = visible_node(&cab, &cam, DISPLAY_NODE);
        DmdRenders {
            lit,
            off,
            half,
            quad,
            quad_all,
        }
    })
}

/// REQ-VIEW-002 (deliverable 1; issue acceptance "DMD all lit vs all off
/// changes only pixels inside the projected display quad (outside ≤
/// 1/255)"): the grey box from the Standard preset (960×540, neutral post
/// chain, no ball) with the score display overridden by an all-lit and an
/// all-off DMD frame: every pixel outside the visible display quad grown by
/// 1 px differs by at most 1/255 in every channel; inside the quad shrunk
/// by 2 px the lit frame's mean 8-bit luma is above the off frame's by at
/// least 8/255. Writes `dmd_lit.png`, `dmd_off.png` and `diff_x16.png`
/// (difference × 16, quad outline in green) after the checks.
#[test]
fn req_view_002_dmd_lit_vs_off_changes_only_the_quad() {
    let d = dmd_renders();
    let n_vis = d.quad.count();
    println!(
        "[kp115_spec] display quad: {} px covered, {n_vis} visible, bbox {:?}",
        d.quad_all.count(),
        d.quad.bbox()
    );
    assert!(
        n_vis >= MIN_QUAD_PX,
        "the display quad shows only {n_vis} px from the Standard camera"
    );
    let outside = whole(W, H).minus(&d.quad.dilate(1));
    let (m_out, n_out) = max_diff(&d.lit, &d.off, &outside);
    let inner = d.quad.erode(2);
    let (l_lit, l_off) = (mean_luma8(&d.lit, &inner), mean_luma8(&d.off, &inner));
    let (m_in, n_in) = max_diff(&d.lit, &d.off, &inner);
    println!(
        "[kp115_spec] outside quad (+1 px): {} px, max diff {m_out}/255, {n_out} px differ",
        outside.count()
    );
    println!(
        "[kp115_spec] inside quad (-2 px): {} px, mean luma lit {l_lit:.2} off {l_off:.2} (diff {:.2}/255), max diff {m_in}, {n_in} px differ",
        inner.count(),
        l_lit - l_off
    );
    let mut fails = Vec::new();
    if m_out > 1 {
        let worst: Vec<(u32, u32)> = outside
            .pixels()
            .filter(|&(x, y)| {
                let (p, q) = (d.lit.pixel(x, y), d.off.pixel(x, y));
                (0..3).any(|k| p[k].abs_diff(q[k]) > 1)
            })
            .take(8)
            .collect();
        fails.push(format!(
            "outside the display quad: max diff {m_out}/255 > 1/255 ({n_out} px differ; e.g. {worst:?})"
        ));
    }
    if inner.count() < MIN_QUAD_PX / 2 {
        fails.push(format!("the eroded quad has only {} px", inner.count()));
    }
    if l_lit - l_off < 8.0 {
        fails.push(format!(
            "inside the display quad the lit DMD is not clearly brighter: mean luma {l_lit:.2} vs {l_off:.2} (< 8/255)"
        ));
    }
    save(&d.lit, "dmd_lit");
    save(&d.off, "dmd_off");
    save(&diff_x16(&d.lit, &d.off, &d.quad), "diff_x16");
    assert!(fails.is_empty(), "DMD lit vs off:\n{}", fails.join("\n"));
}

/// Resolution (pixels per dot) of the reference texture renders.
const TEX_DOT_PX: u32 = 8;

/// Mean linear luma of `pattern` on the grey box's DMD rendered by the
/// public display API (`render_dmd_to_image`, the whole image), decoded
/// sRGB → linear (#97: display textures hold display-encoded bytes).
fn tex_mean(spec: DmdSpec, p: Pattern, dot_px: u32) -> f64 {
    tex_means(spec, p, dot_px).0
}

/// [`tex_mean`], and (diagnostic only) the luma of the decoded mean of the
/// display-encoded bytes: what a pipeline that averages the texture before
/// decoding it (filtering or mip-mapping the encoded values) would show
/// when the quad is minified.
fn tex_means(spec: DmdSpec, p: Pattern, dot_px: u32) -> (f64, f64) {
    let img = render_dmd_to_image(
        gpu(),
        spec,
        &dmd_frame(spec, p),
        spec.width * dot_px,
        spec.height * dot_px,
    )
    .expect("render_dmd_to_image");
    let mut enc = [0.0f64; 3];
    for q in img.pixels.chunks(4) {
        for k in 0..3 {
            enc[k] += f64::from(q[k]);
        }
    }
    let n = f64::from(img.width * img.height);
    let enc_decoded = enc.map(|v| {
        let c = v / n / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    (luma_lin(mean_linear_all(&img)), luma_lin(enc_decoded))
}

/// REQ-VIEW-002 (deliverable 2; issue acceptance "the HDR mean ratio
/// matches the texture ratio within 10 %"): over the visible display quad
/// shrunk by 2 px, the ratio of the mean linear luma (8-bit sRGB decoded;
/// the linear tone map and exposure cancel in the ratio) of the all-lit and
/// all-off frames, R_hdr, is within 10 % of the same ratio of the display
/// texture rendered by the public DMD renderer, R_tex. The lit frame must
/// not clip (no 255 channel in the region). Beyond the brief, the
/// off-independent quotient (half − off) / (lit − off) of a checkerboard
/// frame also matches the texture's within 10 % (docs/DECISIONS.md "#115
/// KP-034 (tester) — HDR ratio of the backbox DMD").
#[test]
fn req_view_002_dmd_hdr_ratio_matches_texture_ratio() {
    let d = dmd_renders();
    let inner = d.quad.erode(2);
    assert!(
        inner.count() >= MIN_QUAD_PX / 2,
        "the eroded display quad has only {} px",
        inner.count()
    );
    let clipped = inner
        .pixels()
        .filter(|&(x, y)| d.lit.pixel(x, y)[..3].contains(&255))
        .count();
    let (lit, off, half) = (
        mean_linear(&d.lit, &inner),
        mean_linear(&d.off, &inner),
        mean_linear(&d.half, &inner),
    );
    let (hl, ho, hh) = (luma_lin(lit), luma_lin(off), luma_lin(half));
    let spec = dmd_spec(grey());
    let mut lines = Vec::new();
    let mut fails = Vec::new();
    if clipped > 0 {
        fails.push(format!(
            "{clipped} px of the lit quad clip at 255 (the ratio is meaningless; lower the exposure)"
        ));
    }
    if ho <= 0.0 {
        fails.push("the all-off quad decodes to 0 (no off level to divide by)".to_owned());
    }
    let r_hdr = hl / ho;
    let q_hdr = (hh - ho) / (hl - ho);
    lines.push(format!(
        "scene: lit {lit:.5?} off {off:.5?} half {half:.5?}; luma lit {hl:.6} off {ho:.6} half {hh:.6}; R_hdr {r_hdr:.3}, Q_hdr {q_hdr:.4}"
    ));
    // The texture at the main resolution and two others (sensitivity).
    let mut r_main = None;
    for dot_px in [TEX_DOT_PX, 4, 2] {
        let (tl, to, th) = (
            tex_mean(spec, Pattern::Lit, dot_px),
            tex_mean(spec, Pattern::Off, dot_px),
            tex_mean(spec, Pattern::Half, dot_px),
        );
        let (r_tex, q_tex) = (tl / to, (th - to) / (tl - to));
        lines.push(format!(
            "texture {}x{} ({dot_px} px/dot): luma lit {tl:.6} off {to:.6} half {th:.6}; R_tex {r_tex:.3}, Q_tex {q_tex:.4}",
            spec.width * dot_px,
            spec.height * dot_px
        ));
        if dot_px == TEX_DOT_PX {
            r_main = Some((to, r_tex, q_tex));
            // Diagnostic: the same quantities if the texture were averaged
            // in display-encoded space before decoding.
            let (el, eo, eh) = (
                tex_means(spec, Pattern::Lit, dot_px).1,
                tex_means(spec, Pattern::Off, dot_px).1,
                tex_means(spec, Pattern::Half, dot_px).1,
            );
            lines.push(format!(
                "diagnostic (texture averaged in display-encoded space, then decoded): R {:.3}, Q {:.4}",
                el / eo,
                (eh - eo) / (el - eo)
            ));
        }
    }
    let (to, r_tex, q_tex) = r_main.unwrap();
    assert!(to > 0.0, "the off texture's mean is 0");
    let rel = (r_hdr - r_tex).abs() / r_tex;
    let qrel = (q_hdr - q_tex).abs() / q_tex;
    lines.push(format!(
        "|R_hdr - R_tex| / R_tex = {:.2} %; |Q_hdr - Q_tex| / Q_tex = {:.2} %",
        rel * 100.0,
        qrel * 100.0
    ));
    for l in &lines {
        println!("[kp115_spec] {l}");
    }
    if rel.is_nan() || rel > 0.10 {
        fails.push(format!(
            "R_hdr {r_hdr:.3} vs R_tex {r_tex:.3}: {:.1} % off (> 10 %)",
            rel * 100.0
        ));
    }
    if qrel.is_nan() || qrel > 0.10 {
        fails.push(format!(
            "Q_hdr {q_hdr:.4} vs Q_tex {q_tex:.4}: {:.1} % off (> 10 %)",
            qrel * 100.0
        ));
    }
    save(&d.half, "dmd_half");
    assert!(
        fails.is_empty(),
        "HDR ratio:\n{}\n{}",
        lines.join("\n"),
        fails.join("\n")
    );
}

/// A test translite of `w × h`: layer 0 white in its upper-left quadrant
/// (rows `< h/2`, columns `< w/2`) and black elsewhere, opaque; layer 1 a
/// mid grey sheet over all of it through a full mask, lit by lamp
/// [`TEST_LAMP`] (`Over`).
fn test_translite(w: u32, h: u32) -> BackglassDesc {
    let mut ul = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let c = if x < w / 2 && y < h / 2 { 255 } else { 0 };
            ul.pixels[i..i + 4].copy_from_slice(&[c, c, c, 255]);
        }
    }
    let mut grey = RgbaImage::new(w, h);
    let mut mask = RgbaImage::new(w, h);
    for i in 0..(w * h) as usize {
        grey.pixels[i * 4..i * 4 + 4].copy_from_slice(&[160, 160, 160, 255]);
        mask.pixels[i * 4..i * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
    }
    BackglassDesc {
        layers: vec![
            BackglassLayer {
                image: ul,
                lamp: None,
            },
            BackglassLayer {
                image: grey,
                lamp: Some(LayerLamp {
                    lamp: LampId(TEST_LAMP),
                    mask,
                    blend: LayerBlend::Over,
                }),
            },
        ],
    }
}

/// The grey box's visuals with the test translite (same size as the grey
/// box's own first translite layer, so the same aspect).
fn translite_visuals() -> TableVisuals {
    let mut v = grey().clone();
    let a = v.displays.as_mut().expect("display assets");
    let (w, h) = a
        .backglass
        .as_ref()
        .and_then(|b| b.layers.first())
        .map(|l| (l.image.width, l.image.height))
        .unwrap_or((800, 600));
    a.backglass = Some(test_translite(w, h));
    v
}

fn snap_with_lamp(level: f32) -> FrameStateSnapshot {
    let mut s = no_ball_snap();
    s.lamps[usize::from(TEST_LAMP)] = level;
    s
}

/// REQ-VIEW-002 (deliverable 3): the translite is drawn upright and follows
/// its lamps inside its quad only. A translite whose art is white in its
/// upper-left quadrant and black elsewhere, seen from the Standard camera
/// (neutral post chain): over the visible `cabinet.backbox.translite`
/// pixels shrunk by 2 px, split into quarters by the sheet's centre in the
/// room (left = −x, up = +z, as seen from the front), the upper-left
/// quarter's mean linear luma is at least 3× each other quarter's. A lamp
/// mask layer lit vs unlit (`snap.lamps[200]`) changes no pixel outside the
/// visible translite grown by 1 px by more than 1/255 and changes the
/// inside. Writes `translite_ul_lit.png`, `translite_lamp_off.png`,
/// `translite_lamp_on.png` after the checks.
#[test]
fn req_view_002_translite_upright_and_lamp_changes_only_its_quad() {
    let ctx = gpu();
    let v = translite_visuals();
    let (cam, cab) = standard();
    let mut r = renderer_with(ctx, &v, neutral_opts(true));
    r.set_camera(cam);
    let off = render2(ctx, &mut r, &[], &snap_with_lamp(0.0));
    let on = render2(ctx, &mut r, &[], &snap_with_lamp(1.0));
    let (vis, all, own) = visible_node(&cab, &cam, TRANSLITE_NODE);
    let inner = vis.erode(2);
    println!(
        "[kp115_spec] translite: {} px covered, {} visible, {} after erosion, bbox {:?}",
        all.count(),
        vis.count(),
        inner.count(),
        vis.bbox()
    );
    assert!(
        inner.count() >= MIN_QUAD_PX,
        "the translite shows only {} px from the Standard camera",
        inner.count()
    );
    // The sheet's centre in the room: the middle of its bounds (a centred
    // rectangle, so also the middle of the opening).
    let i_node = own
        .names
        .iter()
        .position(|n| n == TRANSLITE_NODE)
        .expect("translite node");
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for t in &cab[i_node].1 {
        for p in t {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let c = [
        0.5 * (lo[0] + hi[0]),
        0.5 * (lo[1] + hi[1]),
        0.5 * (lo[2] + hi[2]),
    ];
    // The camera is in front: the room's −x / +z corner of the sheet is the
    // screen's upper-left (else "seen from the front" is not this view).
    let pc = pixel(&cam, c, W, H).expect("centre in front of the eye");
    let pul = pixel(&cam, [lo[0], c[1], hi[2]], W, H).expect("corner in front of the eye");
    assert!(
        pul[0] < pc[0] && pul[1] < pc[1],
        "the Standard camera does not see the translite from the front (corner {pul:?}, centre {pc:?})"
    );
    let mut quarters: [Region; 4] = std::array::from_fn(|_| Region::empty(W, H));
    for (x, y) in inner.pixels() {
        let k = (y * W + x) as usize;
        let p = own.point[k];
        let left = p[0] < c[0];
        let up = p[2] > c[2];
        let q = match (up, left) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        quarters[q].mask[k] = true;
    }
    let names = ["upper-left", "upper-right", "lower-left", "lower-right"];
    let means: Vec<f64> = quarters
        .iter()
        .map(|q| luma_lin(mean_linear(&off, q)))
        .collect();
    let mut fails = Vec::new();
    for (i, q) in quarters.iter().enumerate() {
        println!(
            "[kp115_spec] translite {}: {} px, mean linear luma {:.5}",
            names[i],
            q.count(),
            means[i]
        );
        if q.count() < MIN_QUAD_PX / 4 {
            fails.push(format!("quarter {} has only {} px", names[i], q.count()));
        }
    }
    for i in 1..4 {
        let ratio = means[0] / means[i].max(1e-12);
        println!(
            "[kp115_spec] upper-left / {}: {}",
            names[i],
            if means[i] > 0.0 {
                format!("{ratio:.2}")
            } else {
                "inf (quarter is black)".to_owned()
            }
        );
        if means[0] < 3.0 * means[i] || means[0] <= 0.0 {
            fails.push(format!(
                "upper-left mean luma {:.5} is not >= 3x the {} quarter's {:.5} (art mirrored, flipped or missing)",
                means[0], names[i], means[i]
            ));
        }
    }
    // Lamp toggle.
    let outside = whole(W, H).minus(&vis.dilate(1));
    let (m_out, n_out) = max_diff(&on, &off, &outside);
    let d_in = mean_luma8(&on, &inner) - mean_luma8(&off, &inner);
    let (_, n_in) = max_diff(&on, &off, &inner);
    println!(
        "[kp115_spec] lamp on vs off: outside (+1 px) max diff {m_out}/255 ({n_out} px differ); inside mean luma diff {d_in:.2}/255 ({n_in} px differ)"
    );
    if m_out > 1 {
        fails.push(format!(
            "the translite lamp changed {n_out} px outside the translite (max {m_out}/255 > 1/255)"
        ));
    }
    if n_in * 2 < inner.count() || d_in.abs() < 8.0 {
        fails.push(format!(
            "the translite lamp barely changes the translite: {n_in} of {} px differ, mean luma diff {d_in:.2}",
            inner.count()
        ));
    }
    save(&off, "translite_ul_lit");
    save(&off, "translite_lamp_off");
    save(&on, "translite_lamp_on");
    save(&diff_x16(&on, &off, &vis), "translite_lamp_diff_x16");
    assert!(fails.is_empty(), "translite:\n{}", fails.join("\n"));
}

/// The grey box's visuals without a cabinet (`cabinet_meshes` and
/// `cabinet_geometry` cleared).
fn no_cabinet(v: &TableVisuals) -> TableVisuals {
    let mut n = v.clone();
    n.cabinet_meshes.clear();
    n.cabinet_geometry = None;
    n
}

/// REQ-VIEW-002 (deliverable 4): `backbox_shows_displays()` is
/// (translite on the backbox, score display on the backbox): `(true, true)`
/// for the grey box with the default options; `(false, false)` with
/// `backbox_displays: false`, without a cabinet, or without display assets;
/// `(false, true)` when the table has a score display but no translite. A
/// table with a translite and no score display cannot be built
/// (`DisplayAssets::score` is not optional), so `(true, false)` is not
/// reachable here.
#[test]
fn req_view_002_backbox_shows_displays_reports_what_is_drawn() {
    let ctx = gpu();
    let v = grey();
    assert!(TableRenderOptions::default().backbox_displays);
    let off = TableRenderOptions {
        backbox_displays: false,
        ..TableRenderOptions::default()
    };
    let mut no_displays = v.clone();
    no_displays.displays = None;
    let mut no_translite = v.clone();
    no_translite.displays.as_mut().unwrap().backglass = None;
    let nc = no_cabinet(v);
    assert!(
        nc.room_from_cabinet().is_none(),
        "no cabinet after clearing"
    );
    let cases: [(&str, &TableVisuals, TableRenderOptions, (bool, bool)); 6] = [
        (
            "grey box, default",
            v,
            TableRenderOptions::default(),
            (true, true),
        ),
        ("grey box, backbox_displays false", v, off, (false, false)),
        (
            "no cabinet",
            &nc,
            TableRenderOptions::default(),
            (false, false),
        ),
        (
            "no cabinet, backbox_displays false",
            &nc,
            off,
            (false, false),
        ),
        (
            "displays None",
            &no_displays,
            TableRenderOptions::default(),
            (false, false),
        ),
        (
            "backglass None",
            &no_translite,
            TableRenderOptions::default(),
            (false, true),
        ),
    ];
    let mut fails = Vec::new();
    for (name, vis, opts, want) in cases {
        let r = renderer_with(ctx, vis, opts);
        let got = r.backbox_shows_displays();
        println!("[kp115_spec] backbox_shows_displays {name}: {got:?} (want {want:?})");
        if got != want {
            fails.push(format!("{name}: {got:?}, want {want:?}"));
        }
    }
    assert!(
        fails.is_empty(),
        "backbox_shows_displays:\n{}",
        fails.join("\n")
    );
}

/// REQ-VIEW-002 (deliverable 5, redraw only on change): the same snapshot
/// with the same override rendered twice gives the same frame byte for
/// byte; another override frame changes the frame (inside the display
/// quad); going back restores the first frame byte for byte.
#[test]
fn req_view_002_display_redraw_only_on_change() {
    let ctx = gpu();
    let v = grey();
    let spec = dmd_spec(v);
    let (cam, _) = standard();
    let mut r = renderer_with(ctx, v, neutral_opts(true));
    r.set_camera(cam);
    let snap = no_ball_snap();
    let lit = DisplayContent::Dmd(dmd_frame(spec, Pattern::Lit));
    let half = DisplayContent::Dmd(dmd_frame(spec, Pattern::Half));
    r.set_display_content_override(Some(lit.clone()));
    let a = render2(ctx, &mut r, &[], &snap);
    let b = render1(ctx, &mut r, &[], &snap);
    r.set_display_content_override(Some(lit.clone()));
    let b2 = render1(ctx, &mut r, &[], &snap);
    r.set_display_content_override(Some(half));
    let c = render1(ctx, &mut r, &[], &snap);
    r.set_display_content_override(Some(lit));
    let d = render1(ctx, &mut r, &[], &snap);
    let all = whole(W, H);
    let (_, n_ab) = max_diff(&a, &b, &all);
    let (_, n_ab2) = max_diff(&a, &b2, &all);
    let (m_ac, n_ac) = max_diff(&a, &c, &all);
    let (_, n_ad) = max_diff(&a, &d, &all);
    println!(
        "[kp115_spec] redraw: same {n_ab} px differ, same override re-set {n_ab2} px, other override {n_ac} px (max {m_ac}), back {n_ad} px"
    );
    assert_eq!(
        a.pixels, b.pixels,
        "same override, same snapshot: frame changed"
    );
    assert_eq!(
        a.pixels, b2.pixels,
        "re-setting the same override changed the frame"
    );
    assert!(n_ac > 0, "another override frame did not change the frame");
    assert_eq!(
        a.pixels, d.pixels,
        "going back to the first override did not restore the frame"
    );
}

/// REQ-VIEW-002 / REQ-VIS-003 (deliverable 6, byte identity): with
/// `backbox_displays: false` the grey box's frame (an override set, empty
/// routes) equals the frame of the same visuals with `displays: None` byte
/// for byte (the backbox keeps the generator's plain materials), with the
/// default post chain and with the neutral one; a visuals value without a
/// cabinet renders the same frame for `backbox_displays` true and false.
/// Standard camera, no ball.
#[test]
fn req_view_002_req_vis_003_no_backbox_display_frames_are_byte_identical() {
    let ctx = gpu();
    let v = grey();
    let spec = dmd_spec(v);
    let (cam, _) = standard();
    let snap = no_ball_snap();
    let mut no_displays = v.clone();
    no_displays.displays = None;
    let nc = no_cabinet(v);
    let mut fails = Vec::new();
    for (post_name, base) in [
        ("default post", TableRenderOptions::default()),
        ("neutral post", neutral_opts(true)),
    ] {
        let shot = |vis: &TableVisuals, backbox: bool, ov: bool| {
            let mut r = renderer_with(
                ctx,
                vis,
                TableRenderOptions {
                    backbox_displays: backbox,
                    ..base
                },
            );
            r.set_camera(cam);
            if ov {
                r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(
                    spec,
                    Pattern::Lit,
                ))));
            }
            render2(ctx, &mut r, &[], &snap)
        };
        let off_disp = shot(v, false, false);
        let off_disp_ov = shot(v, false, true);
        let none = shot(&no_displays, true, false);
        let on = shot(v, true, true);
        let nc_on = shot(&nc, true, true);
        let nc_off = shot(&nc, false, true);
        let all = whole(W, H);
        let pairs = [
            (
                "backbox_displays false vs displays None",
                &off_disp,
                &none,
                true,
            ),
            (
                "backbox_displays false with an override vs displays None",
                &off_disp_ov,
                &none,
                true,
            ),
            (
                "no cabinet: backbox_displays true vs false",
                &nc_on,
                &nc_off,
                true,
            ),
            // Control: the backbox display does change the frame.
            (
                "control: backbox_displays true vs false",
                &on,
                &off_disp,
                false,
            ),
        ];
        for (name, a, b, same) in pairs {
            let (m, n) = max_diff(a, b, &all);
            println!("[kp115_spec] {post_name}: {name}: {n} px differ (max {m})");
            if same && a.pixels != b.pixels {
                fails.push(format!("{post_name}: {name}: {n} px differ (max {m}/255)"));
            }
            if !same && n == 0 {
                fails.push(format!("{post_name}: {name}: no pixel differs"));
            }
        }
        if post_name == "default post" {
            save(&off_disp, "backbox_displays_off");
            save(&on, "backbox_displays_on");
        }
    }
    assert!(fails.is_empty(), "byte identity:\n{}", fails.join("\n"));
}

/// REQ-VIEW-003 (deliverable 8, GPU part): the playfield frame of
/// multi-monitor cabinet mode (the Cabinet camera preset, REQ-CAM-004,
/// renderer built with `backbox_displays: false`) equals the frame of the
/// same visuals with `displays: None` byte for byte (no display texture is
/// drawn on the backbox), with and without an override set, for the
/// default and the neutral post chains.
#[test]
fn req_view_003_cabinet_mode_playfield_frame_has_no_backbox_display() {
    let ctx = gpu();
    let v = grey();
    let spec = dmd_spec(v);
    let cam = preset_camera(v, CameraPreset::Cabinet);
    let snap = no_ball_snap();
    let mut no_displays = v.clone();
    no_displays.displays = None;
    let mut fails = Vec::new();
    for (post_name, base) in [
        ("default post", TableRenderOptions::default()),
        ("neutral post", neutral_opts(true)),
    ] {
        let opts = TableRenderOptions {
            backbox_displays: false,
            ..base
        };
        let shot = |vis: &TableVisuals, ov: bool| {
            let mut r = renderer_with(ctx, vis, opts);
            r.set_camera(cam);
            if ov {
                r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(
                    spec,
                    Pattern::Lit,
                ))));
            }
            assert_eq!(r.backbox_shows_displays(), (false, false));
            render2(ctx, &mut r, &[], &snap)
        };
        let a = shot(v, false);
        let a_ov = shot(v, true);
        let b = shot(&no_displays, false);
        let all = whole(W, H);
        for (name, x) in [("no override", &a), ("override", &a_ov)] {
            let (m, n) = max_diff(x, &b, &all);
            println!(
                "[kp115_spec] Cabinet camera, {post_name}, {name}: {n} px differ from displays None (max {m})"
            );
            if x.pixels != b.pixels {
                fails.push(format!("{post_name}, {name}: {n} px differ (max {m}/255)"));
            }
        }
        if post_name == "default post" {
            save(&a, "cabinet_mode_playfield");
        }
    }
    assert!(fails.is_empty(), "cabinet mode:\n{}", fails.join("\n"));
}
