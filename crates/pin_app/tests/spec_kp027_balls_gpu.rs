//! #108 KP-027 Independent Tester GPU spec tests: balls, held balls, the
//! deck and the backbox (SPEC §7.4 REQ-VIS-001, REQ-VIS-002, REQ-VIS-007;
//! SPEC Subphase 5.5), brief items 4 (ball orientation), 5 (held balls
//! hidden), 7 (backbox) and the drawn deck that item 1 counts on.
//!
//! Every frame goes through `TableRenderer::render_to_image` with the post
//! chain neutral (no bloom, no motion blur). D30 order: analytic region
//! assertions (region means and changed-pixel fractions, luminance
//! variance) first, then luma regression snapshots (`KP027_BLESS=1` on
//! lavapipe stores them, only after the analytic checks pass). Images are
//! saved under `<target>/images/kp027_spec/` for the visual checklist.
//!
//! A required GPU target: without an adapter every test fails (never
//! skips; `PIN_REQUIRE_GPU=1`).
#![cfg(feature = "gpu-tests")]

mod spec_kp027_support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use pin_core::ProfileId;
use pin_core::snapshot::{BallState, FrameStateSnapshot, IDENTITY_QUAT};
use pin_render::displays::{DisplayRoute, RgbaImage};
use pin_render::topology::{Rect, SurfaceRole};
use spec_kp027_support::games::{self, Keep, Perturb};
use spec_kp027_support::geom::*;
use spec_kp027_support::gpu::*;
use spec_kp027_support::scene::TableGeom;
use spec_kp027_support::{Shipped, bundle_copy, on_big_stack};

/// A changed pixel differs by more than this in a channel (0..255).
const CHANGE_THR: u8 = 10;

fn visuals(t: Shipped) -> TableVisuals {
    on_big_stack(move || TableVisuals::of(&TableGeom::of(t).checked))
}

/// The load-time snapshot of `t` with no balls.
fn empty_snapshot(t: Shipped) -> FrameStateSnapshot {
    let g = TableGeom::of(t);
    let mut s = FrameStateSnapshot::default();
    for m in &g.rest_slots {
        s.push_dynamic_mesh(*m);
    }
    s
}

fn with_ball(base: &FrameStateSnapshot, b: BallState) -> FrameStateSnapshot {
    let mut s = *base;
    assert!(s.push_ball(b));
    s
}

/// The pixels of `img` whose every channel is above `255 − CHANGE_THR`:
/// clipped so near white that no brighter drawing can change them by more
/// than [`CHANGE_THR`].
fn clipped_white(img: &RgbaImage) -> Mask {
    let mut m = Mask::new(img.width, img.height);
    for (i, bit) in m.bits.iter_mut().enumerate() {
        *bit = (0..3).all(|k| img.pixels[4 * i + k] > 255 - CHANGE_THR);
    }
    m
}

fn frac(m: &Mask, d: &Mask) -> f64 {
    let n = m.count();
    if n == 0 {
        0.0
    } else {
        m.and(d).count() as f64 / n as f64
    }
}

/// The projected disc of a ball of radius `r` at `p` (its silhouette
/// through the current camera, to the pixel).
fn ball_disc(r: &pin_app::orchestrator::TableRenderer, p: V3, rad: f64) -> Mask {
    let (w, h) = r.size();
    let c = project(r, p).expect("ball in front of the camera");
    Mask::disc(w, h, c, rad * px_per_m(r, p, [1.0, 0.0, 0.0]))
}

/// Item 4 (REQ-VIS-002, balls): the ball is drawn with its orientation.
/// For every built-in profile, a ball at rest on the Apex Circuit
/// playfield is rendered with the identity, a 90° turn about table `x`, a
/// 360° turn, a zero and a non-finite quaternion. Over the ball's disc
/// (eroded 2 px): identity and 360° are equal (max 1/255); the 90° turn
/// differs for at least one profile (a ball material with a visible
/// marking); zero and non-finite quaternions render (no panic) and change
/// nothing outside the ball's disc (dilated 3 px), and do not black the
/// ball out (its mean luma at least half the identity's): no non-finite
/// value reaches the frame.
#[test]
fn req_vis_002_ball_orientation_is_drawn() {
    let ctx = gpu();
    let t = Shipped::Apex;
    let v = visuals(t);
    let g = TableGeom::of(t);
    let base = empty_snapshot(t);
    let mut r = renderer(ctx, &v, (200, 200));
    let mut marked = Vec::new();
    let mut failures = Vec::new();
    let mut shot = None;
    for (pi, name) in pin_core::profiles::BUILTIN_PROFILE_NAMES.iter().enumerate() {
        let profile = ProfileId(pi as u16);
        let rad = g.radius(profile);
        let p = [0.150, 0.420, rad];
        let cam = top_down(&r, p, rad * 2.0);
        let ball = |q: [f32; 4]| BallState {
            position_m: p.map(|x| x as f32),
            orientation: q,
            profile,
            ..BallState::default()
        };
        let id = render(
            ctx,
            &mut r,
            cam,
            &[],
            &with_ball(&base, ball(IDENTITY_QUAT)),
        );
        let turned = render(
            ctx,
            &mut r,
            cam,
            &[],
            &with_ball(
                &base,
                ball(quat_axis_angle([1.0, 0.0, 0.0], 90f64.to_radians())),
            ),
        );
        let full = render(
            ctx,
            &mut r,
            cam,
            &[],
            &with_ball(
                &base,
                ball(quat_axis_angle([1.0, 0.0, 0.0], 360f64.to_radians())),
            ),
        );
        let disc = ball_disc(&r, p, rad);
        let inner = disc.erode(2);
        let outer = disc.dilate(3).not();
        let d_turn = mean_abs_diff(&id, &turned, &inner);
        let d_full = max_abs_diff(&id, &full, &inner.or(&outer));
        let (l_id, _) = luma_stats(&id, &inner);
        println!(
            "[kp027_spec] ball {name}: 90° turn mean |diff| {d_turn:.2}/255 over {} px; 360° max \
             |diff| {d_full}",
            inner.count()
        );
        if d_turn > 1.0 {
            marked.push(*name);
        }
        if d_full > 1 {
            failures.push(format!(
                "{name}: a 360° turn draws differently from the identity (max {d_full}/255)"
            ));
        }
        for (what, q) in [
            ("zero", [0.0f32; 4]),
            ("NaN", [f32::NAN, 0.0, 0.0, 1.0]),
            ("infinite", [f32::INFINITY, 0.0, 0.0, f32::NEG_INFINITY]),
        ] {
            let img = render(ctx, &mut r, cam, &[], &with_ball(&base, ball(q)));
            let d_out = max_abs_diff(&id, &img, &outer);
            let (l, _) = luma_stats(&img, &inner);
            if d_out > 1 || l < 0.5 * l_id {
                failures.push(format!(
                    "{name}: a {what} quaternion changes the frame outside the ball by {d_out}/255 \
                     or darkens it (luma {l:.4} vs {l_id:.4})"
                ));
            }
        }
        save(&id, &format!("ball_{name}_identity"));
        save(&turned, &format!("ball_{name}_turned"));
        if shot.is_none() && d_turn > 1.0 {
            shot = Some((format!("ball_{name}_turned"), turned));
        }
    }
    println!("[kp027_spec] profiles whose orientation shows: {marked:?}");
    if marked.is_empty() {
        failures.push(
            "no built-in profile draws differently when turned 90°: the ball's orientation is \
             not drawn (or no ball material has a visible marking)"
                .into(),
        );
    }
    assert!(
        failures.is_empty(),
        "analytic checks before the snapshot:\n{}",
        failures.join("\n")
    );
    if let Some((name, img)) = shot {
        regression_snapshot(ctx, &img, &name);
    }
}

/// Items 5 (acceptance criterion 2, REQ-VIS-007): a ball held in a VUK or
/// scoop is hidden below the playfield. From bot games of Apex Circuit,
/// Sky Deck and the grey box, the first capture of each (the snapshot
/// [`games::HOLD_KEEP_TICKS`] ticks after the ball came to rest in the
/// capture footprint, rendered after the 60 Hz frames before it). Over
/// the ball's capture location (its disc at the
/// deck, eroded 2 px, top-down): the frame equals the same frame without
/// that ball (deck / hole colour: at least 95 % of the pixels within
/// 8/255), while the same ball placed on the deck there (the control) is
/// seen (at least half the pixels change, counted over the pixels that are
/// not clipped white in both the control and the no-ball frame).
#[test]
fn req_vis_007_held_ball_is_hidden() {
    let ctx = gpu();
    let mut failures = Vec::new();
    let mut found = 0;
    let mut shots = Vec::new();
    for t in [Shipped::Apex, Shipped::SkyDeck, Shipped::Greybox] {
        let caps = on_big_stack(move || {
            let mut keep = Keep {
                captures: 1,
                ..Keep::default()
            };
            for game in 0..6 {
                let mut m = games::Metrics::default();
                games::play_game(
                    t,
                    game,
                    games::MAX_GAME_TICKS,
                    &Perturb::default(),
                    &mut m,
                    &mut keep,
                );
                if !keep.caps.is_empty() {
                    break;
                }
            }
            keep.caps
        });
        let Some(cap) = caps.first() else {
            println!(
                "[kp027_spec] {}: no ball held {} ticks in 6 bot games",
                t.dir_name(),
                games::HOLD_KEEP_TICKS
            );
            continue;
        };
        found += 1;
        let g = TableGeom::of(t);
        let v = visuals(t);
        let mut r = renderer(ctx, &v, (200, 200));
        let held = cap.snap.balls()[cap.ball];
        let rad = g.radius(held.profile);
        let hole = g.mechs[cap.mech].position_m;
        let at_deck = [
            f64::from(held.position_m[0]),
            f64::from(held.position_m[1]),
            hole[2],
        ];
        let cam = top_down(&r, at_deck, 0.04);
        let mut without = cap.snap;
        without.ball_count = 0;
        for (k, b) in cap.snap.balls().iter().enumerate() {
            if k != cap.ball {
                without.push_ball(*b);
            }
        }
        let mut control = without;
        control.push_ball(BallState {
            position_m: [
                held.position_m[0],
                held.position_m[1],
                (hole[2] + rad) as f32,
            ],
            ..held
        });
        // The held frame after the frames a presenter drew before it (a
        // renderer may follow the ball into the hole); the references from
        // fresh renderers.
        r.set_camera(cam);
        for fr in &cap.frames {
            let _ = r.render_to_image(ctx, &[], fr).expect("render");
        }
        let a = render(ctx, &mut r, cam, &[], &cap.snap);
        let mut r2 = renderer(ctx, &v, (200, 200));
        let b = render(ctx, &mut r2, cam, &[], &without);
        let mut r3 = renderer(ctx, &v, (200, 200));
        let c = render(ctx, &mut r3, cam, &[], &control);
        let region = ball_disc(&r, at_deck, rad).erode(2);
        let same = 1.0 - frac(&region, &changed(&a, &b, 8));
        // The control is measured where a drawn ball can show at all: a
        // pixel clipped to white (every channel above 255 − CHANGE_THR) in
        // both the no-ball frame and the control cannot change by more than
        // CHANGE_THR, whatever is drawn there. The playfield's art under its
        // clear coat and inserts (REQ-VIS-003) is clipped white around some
        // holes, where a steel ball's highlight is white too (#427 KP-181).
        let observable = region.minus(&clipped_white(&b).and(&clipped_white(&c)));
        let seen = frac(&observable, &changed(&c, &b, CHANGE_THR));
        let tag = format!(
            "{} held ball in {} at {:?} mm (tick {})",
            t.dir_name(),
            g.mechs[cap.mech].id,
            held.position_m.map(|x| (x * 1e4).round() / 10.0),
            cap.snap.tick
        );
        println!(
            "[kp027_spec] {tag}: region {} px; held frame = no-ball frame on {:.0} % (mean |diff| \
             {:.2}); a ball on the deck there changes {:.0} % of the {} px not clipped white",
            region.count(),
            same * 100.0,
            mean_abs_diff(&a, &b, &region),
            seen * 100.0,
            observable.count()
        );
        save(&a, &format!("held_{}_held", t.dir_name()));
        save(&c, &format!("held_{}_control", t.dir_name()));
        if region.count() < 50 || observable.count() < 50 {
            failures.push(format!(
                "{tag}: region too small ({} px, {} px not clipped white)",
                region.count(),
                observable.count()
            ));
            continue;
        }
        if same < 0.95 {
            failures.push(format!(
                "{tag}: the held ball is drawn (only {:.0} % of its location shows the deck / hole)",
                same * 100.0
            ));
        }
        if seen < 0.5 {
            failures.push(format!(
                "{tag}: control: a ball on the deck there is not seen ({:.0} % changed)",
                seen * 100.0
            ));
        }
        shots.push((format!("held_{}", t.dir_name()), a));
    }
    assert!(found >= 2, "held captures found on only {found} tables");
    assert!(
        failures.is_empty(),
        "analytic checks before the snapshots:\n{}",
        failures.join("\n")
    );
    for (name, img) in shots {
        regression_snapshot(ctx, &img, &name);
    }
}

/// `backglass.toml` text with its `[backbox]` table (and `[backbox.*]`
/// sub-tables) removed.
fn without_backbox(text: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for line in text.lines() {
        let l = line.trim_start();
        if l.starts_with('[') {
            let name = l.trim_start_matches('[').trim_start_matches('[');
            skip = name.starts_with("backbox]") || name.starts_with("backbox.");
        }
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Item 7 (Subphase 5.5 deliverable 5, REQ-VIS-001): on Feature Lab the
/// backglass route shows the backbox scene composited: over the backglass
/// viewport the luminance variance is higher than with the backbox scene
/// removed (`[backbox]` deleted from `backglass.toml` in a scratch copy).
#[test]
fn backbox_scene_is_composited_on_the_backglass() {
    let ctx = gpu();
    let t = Shipped::FeatureLab;
    let with = visuals(t);
    let dir = bundle_copy(t, "no_backbox");
    let path = dir.join("backglass.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("[backbox]"),
        "Feature Lab backglass has a [backbox]"
    );
    std::fs::write(&path, without_backbox(&text)).unwrap();
    let plain = on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        TableVisuals::of(&checked)
    });
    let (w, h) = (320u32, 320u32);
    let routes = [DisplayRoute {
        role: SurfaceRole::Backglass,
        window: 0,
        viewport: Rect::new(0, 0, w, h),
        dedicated: true,
    }];
    let snap = empty_snapshot(t);
    let mut r1 = renderer(ctx, &with, (w, h));
    let mut r2 = renderer(ctx, &plain, (w, h));
    let cam = top_down(&r1, [0.25, 0.5, 0.0], 0.6);
    let a = render(ctx, &mut r1, cam, &routes, &snap);
    let b = render(ctx, &mut r2, cam, &routes, &snap);
    save(&a, "backglass_feature_lab_with_backbox");
    save(&b, "backglass_feature_lab_without_backbox");
    let all = Mask::new(w, h).not();
    let (ma, va) = luma_stats(&a, &all);
    let (mb, vb) = luma_stats(&b, &all);
    let diff = changed(&a, &b, CHANGE_THR).count();
    println!(
        "[kp027_spec] feature_lab backglass: with the backbox luma mean {ma:.4} var {va:.6}; \
         without mean {mb:.4} var {vb:.6}; {diff} px differ"
    );
    assert!(
        diff > 0,
        "the backbox scene changes nothing on the backglass"
    );
    assert!(
        va > vb,
        "the backglass with the backbox scene has no more luminance variance ({va:.6}) than \
         without it ({vb:.6})"
    );
    regression_snapshot(ctx, &a, "backglass_feature_lab_with_backbox");
}

/// Item 7 / R11: a Feature Lab bundle whose `backbox.glb` is missing or
/// garbage does not panic the renderer (the loader side, 256 random-bytes
/// cases, is `spec_kp027_props`): 8 cases through validation, the visuals
/// and `TableRenderer::new` + one backglass frame.
#[test]
fn garbage_backbox_scene_does_not_panic_the_renderer() {
    let ctx = gpu();
    let t = Shipped::FeatureLab;
    let dir = bundle_copy(t, "garbage_backbox_gpu");
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let good = std::fs::read(dir.join("backbox.glb")).unwrap();
    for case in 0..8 {
        let bytes: Vec<u8> = match case {
            0 => Vec::new(),
            1 => b"glTF".to_vec(),
            2 => good[..good.len() / 2].to_vec(),
            3 => {
                let mut b = good.clone();
                for _ in 0..64 {
                    let i = (next() as usize) % b.len();
                    b[i] = next() as u8;
                }
                b
            }
            _ => (0..(next() % 4096)).map(|_| next() as u8).collect(),
        };
        if case == 0 {
            let _ = std::fs::remove_file(dir.join("backbox.glb"));
        } else {
            std::fs::write(dir.join("backbox.glb"), &bytes).unwrap();
        }
        let d = dir.clone();
        let vis = on_big_stack(move || validate_table(&d).ok().map(|c| TableVisuals::of(&c)));
        if let Some(v) = vis {
            let mut r = renderer(ctx, &v, (96, 96));
            let routes = [DisplayRoute {
                role: SurfaceRole::Backglass,
                window: 0,
                viewport: Rect::new(0, 0, 96, 96),
                dedicated: true,
            }];
            let cam = top_down(&r, [0.25, 0.5, 0.0], 0.6);
            let img: RgbaImage = render(ctx, &mut r, cam, &routes, &empty_snapshot(t));
            assert_eq!(img.pixels.len(), 96 * 96 * 4);
        }
        println!("[kp027_spec] garbage backbox.glb case {case}: survived");
    }
}
