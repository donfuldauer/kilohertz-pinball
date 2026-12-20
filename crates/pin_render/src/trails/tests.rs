//! GPU-free unit tests of the trail history, the parameters and the ribbon
//! geometry (#534 KP-237). Each test names the requirement it checks.

use super::*;
use proptest::prelude::*;

fn sample(x: f32, y: f32) -> TrailSample {
    TrailSample {
        position: [x, y, 0.0135],
        radius: 0.0135,
        tint: [0.8, 0.8, 0.9],
        layer: 0,
    }
}

fn one(s: Option<TrailSample>) -> [Option<TrailSample>; 1] {
    [s]
}

fn collected(h: &TrailHistory, slot: usize, length_ms: u32) -> Vec<TrailPoint> {
    let mut out = [TrailPoint::default(); TRAIL_CAPACITY];
    let n = h.collect(slot, length_ms, &mut out);
    out[..n].to_vec()
}

/// Deliverable "fixed-size ring": a run recording far more than
/// TRAIL_CAPACITY points never stores or returns more than the ring holds.
#[test]
fn kp237_ring_is_fixed_size() {
    let mut h = TrailHistory::new();
    for k in 0..2000u64 {
        // 1 cm per 4 ms = 2.5 m/s: never a teleport.
        // A zig-zag: never a jump.
        let x = if (k / 50) % 2 == 0 {
            k % 50
        } else {
            50 - k % 50
        };
        h.record(k * 4, &one(Some(sample(x as f32 * 0.01, 0.2))));
        assert!(h.len(0) <= TRAIL_CAPACITY);
    }
    assert_eq!(h.len(0), TRAIL_CAPACITY);
    let mut big = [TrailPoint::default(); 2 * TRAIL_CAPACITY];
    let n = h.collect(0, MAX_LENGTH_MS, &mut big);
    // 1000 ms of 4 ms points: 251, within the ring (256 points span 1020 ms).
    assert_eq!(n, 251);
    assert_eq!(big[n - 1].tick, 1999 * 4, "newest last");
}

/// Requirement "length 50-1000 ms": collect keeps exactly the points at
/// most length_ms old, with the length clamped to 50..=1000.
#[test]
fn kp237_collect_honours_length_and_clamps() {
    let mut h = TrailHistory::new();
    for k in 0..=250u64 {
        h.record(k * 4, &one(Some(sample(0.001 * k as f32, 0.1))));
    }
    // Ages 0, 4, ..., 1000 ms.
    for (len, expect) in [
        (0u32, 50 / 4 + 1),
        (10, 50 / 4 + 1),
        (50, 50 / 4 + 1),
        (100, 100 / 4 + 1),
        (250, 250 / 4 + 1),
        (1000, 251),
        (5000, 251),
        (u32::MAX, 251),
    ] {
        let pts = collected(&h, 0, len);
        assert_eq!(pts.len(), expect, "length {len}");
        let max_age = u64::from(clamp_length(len));
        assert!(pts.iter().all(|p| 1000 - p.tick <= max_age));
        assert_eq!(pts.last().unwrap().tick, 1000);
    }
}

/// Requirement "never drawn while the ball is hidden in a mechanism": a
/// `None` sample clears the slot at once, and a reappearance starts a new
/// strip.
#[test]
fn kp237_hidden_slot_clears() {
    let mut h = TrailHistory::new();
    for k in 0..20u64 {
        h.record(k * 4, &one(Some(sample(0.01 * k as f32, 0.1))));
    }
    assert_eq!(h.len(0), 20);
    h.record(80, &one(None));
    assert_eq!(h.len(0), 0);
    assert!(collected(&h, 0, 250).is_empty());
    h.record(84, &one(Some(sample(0.2, 0.1))));
    assert_eq!(collected(&h, 0, 250).len(), 1, "a new strip");
    // A shorter samples slice: the missing slots are absent.
    h.record(88, &[]);
    assert_eq!(h.len(0), 0);
}

/// Requirement "break on a teleport such as a lock re-serve": a jump from a
/// lock to the shooter lane leaves only the post-jump strip.
#[test]
fn kp237_teleport_leaves_only_post_jump_strip() {
    let mut h = TrailHistory::new();
    for k in 0..10u64 {
        h.record(k * 16, &one(Some(sample(0.1 + 0.01 * k as f32, 0.9))));
    }
    // Re-served 0.6 m away one frame later (37 m/s).
    h.record(160, &one(Some(sample(0.5, 0.4))));
    h.record(176, &one(Some(sample(0.5, 0.42))));
    let pts = collected(&h, 0, 1000);
    assert_eq!(pts.len(), 2);
    assert!(pts.iter().all(|p| p.position[0] == 0.5));
    // A long gap is a break too, whatever the distance.
    h.record(176 + MAX_GAP_TICKS + 1, &one(Some(sample(0.5, 0.42))));
    assert_eq!(collected(&h, 0, 1000).len(), 1);
}

/// Requirement "break on a teleport" (negative): a slow long path is one
/// strip, and a change of layer alone does not break it.
#[test]
fn kp237_slow_path_and_layer_change_are_not_teleports() {
    let mut h = TrailHistory::new();
    for k in 0..60u64 {
        let mut s = sample(0.02 * k as f32, 0.3);
        s.layer = u8::from(k >= 30);
        // 2 cm per 16 ms = 1.25 m/s over 1.2 m in total.
        h.record(k * 16, &one(Some(s)));
    }
    let pts = collected(&h, 0, 1000);
    assert_eq!(pts.len(), 60);
    assert_eq!(pts[29].layer, 0);
    assert_eq!(pts[30].layer, 1);
    // Just under the speed limit over a long step: not a teleport.
    assert!(!is_teleport([0.0; 3], [0.29, 0.0, 0.0], 10));
    assert!(is_teleport([0.0; 3], [0.31, 0.0, 0.0], 10));
    // Short steps are never teleports, even at once.
    assert!(!is_teleport([0.0; 3], [0.05, 0.0, 0.0], 0));
    assert!(is_teleport([0.0; 3], [0.051, 0.0, 0.0], 0));
    assert!(is_teleport([0.0; 3], [f32::NAN, 0.0, 0.0], 4));
}

/// `record` rule: a tick lower than the last one recorded clears every slot
/// (replay restart, reload).
#[test]
fn kp237_tick_going_backwards_clears() {
    let mut h = TrailHistory::new();
    let both = [Some(sample(0.1, 0.1)), Some(sample(0.3, 0.3))];
    h.record(100, &both);
    h.record(116, &both);
    assert_eq!((h.len(0), h.len(1)), (2, 2));
    h.record(50, &both);
    assert_eq!((h.len(0), h.len(1)), (1, 1));
    assert_eq!(h.last_tick(), Some(50));
    assert_eq!(collected(&h, 1, 250)[0].tick, 50);
    h.clear();
    assert!(h.is_empty());
    assert_eq!(h.last_tick(), None);
    assert_eq!(collected(&h, 0, 250).len(), 0);
}

/// `record` rule: a sample under SAMPLE_INTERVAL_TICKS after the newest
/// point replaces it (the head follows the ball, count unchanged).
#[test]
fn kp237_head_replaced_under_interval() {
    let mut h = TrailHistory::new();
    h.record(0, &one(Some(sample(0.0, 0.0))));
    h.record(4, &one(Some(sample(0.01, 0.0))));
    assert_eq!(h.len(0), 2);
    h.record(6, &one(Some(sample(0.015, 0.0))));
    assert_eq!(h.len(0), 2);
    let pts = collected(&h, 0, 250);
    assert_eq!(pts[1].position[0], 0.015);
    assert_eq!(pts[1].tick, 6);
    // The same tick again (a second frame of one snapshot).
    h.record(6, &one(Some(sample(0.015, 0.0))));
    assert_eq!(h.len(0), 2);
    h.record(10, &one(Some(sample(0.02, 0.0))));
    assert_eq!(h.len(0), 3);
}

/// `collect` edge cases: unknown slots, slots beyond MAX_BALLS in the input,
/// a short output keeps the newest points, non-finite positions hide.
#[test]
fn kp237_collect_edges() {
    let mut h = TrailHistory::new();
    let mut many = [None; MAX_BALLS + 4];
    many[MAX_BALLS + 1] = Some(sample(0.1, 0.1));
    many[3] = Some(sample(0.2, 0.2));
    h.record(0, &many);
    h.record(8, &many);
    h.record(16, &many);
    assert_eq!(collected(&h, MAX_BALLS + 1, 250).len(), 0);
    assert_eq!(h.len(MAX_BALLS + 1), 0);
    assert_eq!(collected(&h, 3, 250).len(), 3);
    let mut two = [TrailPoint::default(); 2];
    assert_eq!(h.collect(3, 250, &mut two), 2);
    assert_eq!((two[0].tick, two[1].tick), (8, 16));
    assert_eq!(h.collect(3, 250, &mut []), 0);
    many[3] = Some(sample(f32::NAN, 0.2));
    h.record(20, &many);
    assert_eq!(h.len(3), 0);
    assert!(format!("{h:?}").contains("TrailHistory"));
    assert_eq!(TrailHistory::default().len(0), 0);
}

/// Requirement "settings ... opacity, colour and fade" (defaults and the
/// arithmetic helpers).
#[test]
fn kp237_params_defaults_and_helpers() {
    let d = TrailParams::default();
    assert!(!d.enabled, "off by default");
    assert_eq!(d.length_ms, 250);
    assert_eq!(d.opacity, 0.6);
    assert_eq!(d.color, TrailColor::BallTint);
    assert_eq!(d.fade, 1.0);
    assert_eq!(d.sanitized(), d);
    assert_eq!(d.alpha_at(0), 0.6);
    assert!((d.alpha_at(125) - 0.3).abs() < 1e-6);
    assert_eq!(d.alpha_at(250), 0.0);
    assert_eq!(d.alpha_at(10_000), 0.0);
    assert_eq!(d.half_width_at(0.02, 0), 0.02);
    assert!((d.half_width_at(0.02, 250) - 0.01).abs() < 1e-7);
    assert_eq!(age_fraction(25, 10), 0.5, "length clamped to 50");
}

proptest! {
    /// Requirement "settings sanitized": any input gives values in range,
    /// and non-finite values give that field's default.
    #[test]
    fn kp237_params_sanitized_in_range(
        enabled in any::<bool>(),
        length_ms in any::<u32>(),
        opacity in any::<f32>(),
        fade in any::<f32>(),
        fixed in any::<Option<[f32; 3]>>(),
    ) {
        let p = TrailParams {
            enabled,
            length_ms,
            opacity,
            color: fixed.map_or(TrailColor::BallTint, TrailColor::Fixed),
            fade,
        };
        let s = p.sanitized();
        prop_assert_eq!(s.enabled, enabled);
        prop_assert!((MIN_LENGTH_MS..=MAX_LENGTH_MS).contains(&s.length_ms));
        prop_assert!((0.0..=1.0).contains(&s.opacity));
        prop_assert!((0.0..=1.0).contains(&s.fade));
        if !opacity.is_finite() { prop_assert_eq!(s.opacity, DEFAULT_OPACITY); }
        if !fade.is_finite() { prop_assert_eq!(s.fade, DEFAULT_FADE); }
        if opacity.is_finite() { prop_assert_eq!(s.opacity, opacity.clamp(0.0, 1.0)); }
        match (fixed, s.color) {
            (None, c) => prop_assert_eq!(c, TrailColor::BallTint),
            (Some(c), TrailColor::Fixed(o)) => {
                prop_assert!(c.iter().all(|v| v.is_finite()));
                prop_assert!(o.iter().all(|v| (0.0..=1.0).contains(v)));
            }
            (Some(c), TrailColor::BallTint) => {
                prop_assert!(c.iter().any(|v| !v.is_finite()));
            }
        }
        prop_assert_eq!(s.sanitized(), s, "idempotent");
        let a = s.alpha_at(u64::from(length_ms % 2000));
        prop_assert!((0.0..=1.0).contains(&a));
    }

    /// Requirement "fixed-size ring" and the collect rules, for random moves:
    /// collect is time-ordered, never longer than the ring, never holds a
    /// point older than the length, and no step inside a strip is a
    /// teleport.
    #[test]
    fn kp237_history_invariants(
        steps in prop::collection::vec(
            (0u64..40, -0.4f32..0.4, -0.4f32..0.4, any::<bool>(), 0u8..3, 0usize..3),
            1..400,
        ),
        length_ms in 0u32..2000,
    ) {
        let mut h = TrailHistory::new();
        let mut tick = 0u64;
        let mut pos = [[0.3f32, 0.3]; 3];
        for (dt, dx, dy, hide, layer, slot) in steps {
            tick += dt;
            // Mostly small steps; an occasional large one.
            let scale = if dt % 7 == 0 { 1.0 } else { 0.05 };
            pos[slot][0] += dx * scale;
            pos[slot][1] += dy * scale;
            let mut samples = [None; 3];
            for (i, s) in samples.iter_mut().enumerate() {
                if !(hide && i == slot) {
                    let mut smp = sample(pos[i][0], pos[i][1]);
                    smp.layer = layer;
                    *s = Some(smp);
                }
            }
            h.record(tick, &samples);
            for s in 0..3 {
                let pts = collected(&h, s, length_ms);
                prop_assert!(pts.len() <= TRAIL_CAPACITY);
                prop_assert!(h.len(s) <= TRAIL_CAPACITY);
                let len = u64::from(clamp_length(length_ms));
                for w in pts.windows(2) {
                    prop_assert!(w[0].tick < w[1].tick, "time-ordered");
                    prop_assert!(!is_teleport(w[0].position, w[1].position, w[1].tick - w[0].tick));
                }
                for p in &pts {
                    prop_assert!(tick - p.tick <= len);
                }
                if hide && s == slot {
                    prop_assert!(pts.is_empty());
                } else {
                    prop_assert_eq!(pts.last().map(|p| p.tick), Some(tick));
                }
            }
        }
    }

    /// Ribbon geometry: never more vertices than the staging holds, every
    /// vertex finite with alpha in 0..=opacity, for random histories.
    #[test]
    fn kp237_vertices_bounded_and_finite(
        steps in prop::collection::vec((1u64..30, -0.02f32..0.02, -0.02f32..0.02), 0..200),
        opacity in 0.0f32..=1.0,
        fade in 0.0f32..=1.0,
    ) {
        let mut h = TrailHistory::new();
        let (mut t, mut x, mut y) = (0u64, 0.5f32, 0.5f32);
        for (dt, dx, dy) in steps {
            t += dt;
            x += dx;
            y += dy;
            let s = Some(sample(x, y));
            h.record(t, &[s, s.map(|mut v| { v.position[0] += 0.1; v })]);
        }
        let params = TrailParams { enabled: true, opacity, fade, ..TrailParams::default() };
        let vp = crate::debug::Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]).view_proj;
        let mut scratch = [TrailPoint::default(); TRAIL_CAPACITY];
        let mut out = vec![TrailVertex::default(); MAX_TRAIL_VERTICES];
        let n = build_vertices(&h, &params, &vp, [256.0, 256.0], &mut scratch, &mut out);
        prop_assert_eq!(n % VERTICES_PER_SEGMENT, 0);
        prop_assert!(n <= MAX_TRAIL_VERTICES);
        for v in &out[..n] {
            prop_assert!(v.clip.iter().chain(&v.color).all(|c| c.is_finite()));
            prop_assert!(v.color[3] >= 0.0 && v.color[3] <= opacity + 1e-6);
        }
    }
}

/// Ribbon geometry, analytic: a straight horizontal two-point trail under a
/// top-down orthographic camera gives one quad whose half-width is the
/// ball radius (fade 0) in pixels, coloured by the tint or the fixed colour.
#[test]
fn kp237_vertices_straight_segment() {
    let mut h = TrailHistory::new();
    h.record(0, &one(Some(sample(0.25, 0.5))));
    h.record(100, &one(Some(sample(0.75, 0.5))));
    let vp = crate::debug::Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]).view_proj;
    let mut scratch = [TrailPoint::default(); TRAIL_CAPACITY];
    let mut out = [TrailVertex::default(); 64];
    let mut params = TrailParams {
        enabled: true,
        fade: 0.0,
        opacity: 0.5,
        ..TrailParams::default()
    };
    let n = build_vertices(&h, &params, &vp, [256.0, 256.0], &mut scratch, &mut out);
    assert_eq!(n, 6);
    // Half-width 0.0135 m = 0.027 NDC units over 2 m of NDC per 1 m.
    let ys: Vec<f32> = out[..6].iter().map(|v| v.clip[1]).collect();
    for y in ys {
        assert!((y.abs() - 0.027).abs() < 1e-5, "{y}");
    }
    assert!(out[..6].iter().all(|v| v.color == [0.8, 0.8, 0.9, 0.5]));
    params.color = TrailColor::Fixed([1.0, 0.0, 0.0]);
    build_vertices(&h, &params, &vp, [256.0, 256.0], &mut scratch, &mut out);
    assert!(out[..6].iter().all(|v| v.color == [1.0, 0.0, 0.0, 0.5]));
    // Fade 1 at length 100: the old end is transparent and half as wide.
    params.fade = 1.0;
    params.length_ms = 100;
    build_vertices(&h, &params, &vp, [256.0, 256.0], &mut scratch, &mut out);
    let old: Vec<_> = out[..6].iter().filter(|v| v.clip[0] < 0.0).collect();
    assert!(
        old.iter()
            .all(|v| v.color[3] == 0.0 && (v.clip[1].abs() - 0.0135).abs() < 1e-5)
    );
    // Disabled, transparent, an empty viewport or a lone point: nothing.
    for p in [
        TrailParams {
            enabled: false,
            ..params
        },
        TrailParams {
            opacity: 0.0,
            ..params
        },
    ] {
        assert_eq!(
            build_vertices(&h, &p, &vp, [256.0, 256.0], &mut scratch, &mut out),
            0
        );
    }
    assert_eq!(
        build_vertices(&h, &params, &vp, [0.0, 256.0], &mut scratch, &mut out),
        0
    );
    assert_eq!(
        build_vertices(
            &h,
            &params,
            &vp,
            [256.0, 256.0],
            &mut scratch,
            &mut out[..5]
        ),
        0
    );
    h.record(300, &one(Some(sample(0.8, 0.5))));
    h.record(300 + MAX_GAP_TICKS + 1, &one(Some(sample(0.8, 0.5))));
    assert_eq!(
        build_vertices(&h, &params, &vp, [256.0, 256.0], &mut scratch, &mut out),
        0
    );
    assert_eq!(
        build_vertices(
            &TrailHistory::new(),
            &params,
            &vp,
            [256.0, 256.0],
            &mut scratch,
            &mut out
        ),
        0
    );
}

/// A segment with an end behind a perspective camera is skipped.
#[test]
fn kp237_vertices_skip_points_behind_the_camera() {
    let cam = crate::pbr::PbrCamera::look_at(
        [0.0, -1.0, 0.5],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        1.0,
        1.0,
        0.01,
        10.0,
    );
    let vp = cam.view_proj();
    let mut h = TrailHistory::new();
    h.record(0, &one(Some(sample(0.0, -1.5))));
    h.record(16, &one(Some(sample(0.0, -1.48))));
    h.record(32, &one(Some(sample(0.0, -1.46))));
    let mut scratch = [TrailPoint::default(); TRAIL_CAPACITY];
    let mut out = [TrailVertex::default(); 64];
    let p = TrailParams {
        enabled: true,
        ..TrailParams::default()
    };
    assert_eq!(
        build_vertices(&h, &p, &vp, [64.0, 64.0], &mut scratch, &mut out),
        0
    );
    let mut h = TrailHistory::new();
    h.record(0, &one(Some(sample(0.0, 0.0))));
    h.record(16, &one(Some(sample(0.01, 0.0))));
    assert_eq!(
        build_vertices(&h, &p, &vp, [64.0, 64.0], &mut scratch, &mut out),
        6
    );
}

/// The shader parses and validates (no GPU needed).
#[test]
fn kp237_shader_validates() {
    let module = naga::front::wgsl::parse_str(renderer::SHADER).expect("parse");
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .expect("valid");
}

/// The occluder box helper emits 12 triangles in clip space.
#[test]
fn kp237_box_vertices() {
    let vp = crate::debug::Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]).view_proj;
    let b = TrailOccluder {
        min: [0.25, 0.25, 0.0],
        max: [0.75, 0.75, 0.1],
        color: [0.0, 1.0, 0.0, 1.0],
    };
    let v = renderer::box_vertices(&b, &vp);
    assert!(
        v.iter()
            .all(|v| v.clip[0].abs() <= 0.5 + 1e-6 && v.color == b.color)
    );
}
