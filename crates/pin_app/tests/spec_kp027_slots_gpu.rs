//! #108 KP-027 Independent Tester GPU spec tests: the moving parts are
//! drawn where their slots put them (SPEC §7.4 REQ-VIS-002, SPEC
//! Appendix A.5 "Dynamic mesh slot convention") and the drawn bat is the
//! physics bat (acceptance criterion 1, REQ-VIS-002), brief items 2
//! (rendered bat), 3 (slot poses) and 8 (random slots).
//!
//! Every frame is rendered through `TableRenderer::render_to_image` with
//! the post chain neutral (no bloom, no motion blur), from cameras set
//! through `set_camera`; table points are projected through
//! `TableRenderer::camera()`. D30 order: analytic region assertions first
//! (changed-pixel regions against the footprints the contract predicts,
//! computed by independent maths from the bundle glTF's rest geometry),
//! then a luma regression snapshot (stored only after the analytic checks
//! pass; `KP027_BLESS=1` on lavapipe). Images are saved under
//! `<target>/images/kp027_spec/` for the verifier's visual checklist.
//!
//! A required GPU target: without an adapter every test fails (never
//! skips; `PIN_REQUIRE_GPU=1`).
#![cfg(feature = "gpu-tests")]

mod spec_kp027_support;

use pin_app::orchestrator::{TableRenderer, TableVisuals, load_checked};
use pin_core::schema::table::MechKind;
use pin_core::snapshot::{FrameStateSnapshot, IDENTITY_QUAT, MAX_DYNAMIC_MESHES, MeshTransform};
use pin_render::displays::RgbaImage;
use pin_sim::SimConfig;
use proptest::prelude::*;
use spec_kp027_support::games::{self, Keep, Perturb};
use spec_kp027_support::geom::*;
use spec_kp027_support::gpu::*;
use spec_kp027_support::scene::{PoseRule, TableGeom, pose_point, pose_rule};
use spec_kp027_support::{Shipped, on_big_stack};
use std::sync::OnceLock;

/// The tables whose mech kinds item 3 covers (brief: Sky Deck, Apex,
/// Feature Lab).
const SLOT_TABLES: [Shipped; 3] = [Shipped::SkyDeck, Shipped::Apex, Shipped::FeatureLab];

/// A changed pixel differs by more than this in a channel (0..255).
const CHANGE_THR: u8 = 10;

/// Within a part's posed-only and rest-only footprints, a pixel counts as
/// changed when it differs by more than this in a channel (0..255). The
/// rest and posed frames are renders of the same table from the same
/// camera, so they differ only where the part moved (0 px outside the
/// footprints at any threshold from 0 to 5, every mech of the three
/// tables, lavapipe). A part close in tone to the deck under it still
/// changes its footprint by more than 2: the Newton cradle at rest lies on
/// the playfield's art (REQ-VIS-003) at 3 to 9/255 from it on Sky Deck and
/// 5 to 12+/255 on Apex Circuit (#427 KP-181), below [`CHANGE_THR`].
const FOOTPRINT_THR: u8 = 2;

/// A table's visuals and its load-time snapshot (rest slots).
struct Fixture {
    geom: &'static TableGeom,
    visuals: TableVisuals,
    rest: FrameStateSnapshot,
}

fn fixture(t: Shipped) -> &'static Fixture {
    static F: [OnceLock<Fixture>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let i = spec_kp027_support::ALL
        .iter()
        .position(|&x| x == t)
        .unwrap();
    F[i].get_or_init(|| {
        on_big_stack(move || {
            let geom = TableGeom::of(t);
            let mut sim = load_checked(&geom.checked, SimConfig::default())
                .unwrap_or_else(|e| panic!("load_checked: {e}"));
            if sim.snapshot().dynamic_mesh_count == 0 {
                sim.advance(1);
            }
            let rest = *sim.snapshot();
            let visuals = TableVisuals::of(&geom.checked);
            // The four shipped fixtures have no motors. Sky Deck's Falcon
            // uses one additional slot shared by all its material groups.
            let mech_count = geom.mechs.len().min(MAX_DYNAMIC_MESHES);
            let falcon = t == Shipped::SkyDeck;
            assert_eq!(
                usize::from(rest.dynamic_mesh_count),
                mech_count + usize::from(falcon),
                "{}: expected one slot per mech and suspended owner (SPEC A.5)",
                t.dir_name()
            );
            if falcon {
                assert_eq!(rest.dynamic_meshes()[mech_count], MeshTransform::default());
                let mut groups = 0;
                for (i, mesh) in visuals.meshes.iter().enumerate() {
                    if mesh.name.starts_with("model:falcon#") {
                        groups += 1;
                        assert_eq!(
                            visuals.parts.binding(i).and_then(|binding| binding.slot()),
                            Some(mech_count),
                            "{} should follow the Falcon suspension",
                            mesh.name
                        );
                    }
                }
                assert!(groups >= 3, "missing Falcon material groups");
            }
            Fixture {
                geom,
                visuals,
                rest,
            }
        })
    })
}

/// `base` with its slots replaced by `slots`, pushed one by one.
fn with_slots(base: &FrameStateSnapshot, slots: &[MeshTransform]) -> FrameStateSnapshot {
    let mut s = *base;
    s.dynamic_mesh_count = 0;
    for m in slots {
        assert!(s.push_dynamic_mesh(*m), "at most 64 slots");
    }
    s
}

fn unit_dir(g: &TableGeom, i: usize) -> V3 {
    let a = f64::from(g.manifest.mechs[i].angle_deg.unwrap_or(90.0)).to_radians();
    [a.cos(), a.sin(), 0.0]
}

/// The test slot of mech `i` (SPEC A.5 per kind; `rest` is the published
/// rest slot), or `None` for a kind without moving parts.
fn test_slot(g: &TableGeom, i: usize, rest: &MeshTransform) -> Option<MeshTransform> {
    let m = &g.mechs[i];
    if m.parts.is_empty() {
        return None;
    }
    let u = unit_dir(g, i);
    let t = |p: V3| MeshTransform {
        position_m: p.map(|x| x as f32),
        orientation: IDENTITY_QUAT,
    };
    let rot = |axis: V3, deg: f64| MeshTransform {
        position_m: rest.position_m,
        orientation: quat_axis_angle(axis, deg.to_radians()),
    };
    Some(match m.kind {
        // Dropped by its whole height: slot z = −depth.
        MechKind::DropTarget => {
            let (lo, hi) = z_range(g, i);
            t([0.0, 0.0, -(hi - lo)])
        }
        // The arm out along the kick axis.
        MechKind::Sling | MechKind::Kickback => t(scale(u, 0.010)),
        // The rod pulled back (negative along the launch axis).
        MechKind::Plunger => t(scale(u, -0.020)),
        // A radial kick offset of the ring.
        MechKind::Bumper => t([0.004, 0.0, 0.0]),
        // The flap turned 90° about its pivot axis (across the lane).
        MechKind::Spinner => rot([-u[1], u[0], 0.0], 90.0),
        // A gate swung 60° about its hinge axis −(z × u), across the lane
        // (the pivot unchanged).
        MechKind::Gate => rot([u[1], -u[0], 0.0], 60.0),
        // A diverter blade swung 60° about its vertical hinge.
        MechKind::Diverter => rot([0.0, 0.0, 1.0], 60.0),
        // The cradle frame (a full transform) moved 15 mm across and swung
        // 60° (within ±π/2) about −(z × u).
        MechKind::NewtonBall => {
            let mut s = rot([u[1], -u[0], 0.0], 60.0);
            s.position_m[0] += 0.015;
            s
        }
        MechKind::Vuk | MechKind::StandupTarget => return None,
    })
}

/// The alpha of the deck surface under mech `i` (the `floor` / `decks[*]`
/// node with a triangle under its position, at its height within 1 mm).
fn deck_alpha(g: &TableGeom, i: usize) -> f32 {
    let p = g.mechs[i].position_m;
    g.nodes
        .iter()
        .filter(|n| n.name == "floor" || n.name.starts_with("decks"))
        .find(|n| n.tris.iter().any(|t| tri_distance(p, t) < 0.001))
        .map_or(1.0, |n| n.alpha)
}

fn z_range(g: &TableGeom, i: usize) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &k in &g.mechs[i].parts {
        for t in &g.nodes[k].tris {
            for p in t {
                lo = lo.min(p[2]);
                hi = hi.max(p[2]);
            }
        }
    }
    (lo, hi)
}

/// The moving parts of mech `i` posed by `slot` (independent maths; `rest`
/// is the published rest slot).
fn posed_tris(
    g: &TableGeom,
    i: usize,
    drawn: &TableVisuals,
    slot: &MeshTransform,
    rest: &MeshTransform,
) -> Vec<Tri> {
    let rule = pose_rule(g.mechs[i].kind);
    rest_tris(g, i, drawn)
        .into_iter()
        .map(|t| t.map(|p| pose_point(rule, slot, rest, p)))
        .collect()
}

/// The moving part of mech `i` at rest: its part nodes from the bundle.
/// A gate is drawn as the scene dresses it, which for a gate hung from an
/// overhead hinge is a slotted sheet with the straps and knuckles that
/// link it to the hinge; those links move with the flap, so the drawn
/// mesh of the same name (from `drawn`) stands in for the bundle node.
fn rest_tris(g: &TableGeom, i: usize, drawn: &TableVisuals) -> Vec<Tri> {
    let m = &g.mechs[i];
    m.parts
        .iter()
        .flat_map(|&k| {
            let node = &g.nodes[k];
            let dressed = (m.kind == MechKind::Gate)
                .then(|| drawn_tris(drawn, |name| name == node.name))
                .filter(|t| !t.is_empty());
            dressed.unwrap_or_else(|| node.tris.clone())
        })
        .collect()
}

/// The world-space triangles of the drawn table meshes whose name passes
/// `keep`.
fn drawn_tris(drawn: &TableVisuals, keep: impl Fn(&str) -> bool) -> Vec<Tri> {
    drawn
        .meshes
        .iter()
        .filter(|mesh| keep(&mesh.name))
        .flat_map(|mesh| {
            mesh.indices.chunks_exact(3).filter_map(|t| {
                let p = |k: u32| {
                    let q = mesh.positions.get(k as usize)?;
                    Some(apply_point(&mesh.model, v(*q)))
                };
                Some([p(t[0])?, p(t[1])?, p(t[2])?])
            })
        })
        .collect()
}

/// The deck plane of mech `i`: its position height, except for a gate or
/// diverter, whose position is its hinge (above the deck for a gate hung
/// from an overhead pin): there it is the part's lowest point when lower.
fn deck_z(g: &TableGeom, i: usize) -> f64 {
    let z = g.mechs[i].position_m[2];
    match g.mechs[i].kind {
        MechKind::Gate | MechKind::Diverter => z.min(z_range(g, i).0),
        _ => z,
    }
}

/// The triangles that can be seen from above: those reaching more than
/// 0.1 mm above the mech's own deck plane (a part sunk below its deck, or
/// level with it, is hidden by it; flush details lie 0.2 to 0.4 mm above).
fn above_deck(g: &TableGeom, i: usize, tris: Vec<Tri>) -> Vec<Tri> {
    let z = deck_z(g, i) + 0.0001;
    tris.into_iter()
        .filter(|t| t.iter().any(|p| p[2] > z))
        .collect()
}

/// The mech's own static details standing above its deck (cover, cap,
/// body, bracket, pivot rod): they hide the moving parts under them. A
/// gate's details are taken as drawn (the dressing hangs its hinge pin
/// and bearings on them), as for its moving part in [`rest_tris`].
fn occluders(g: &TableGeom, i: usize, drawn: &TableVisuals) -> Vec<Tri> {
    let prefix = format!("visual:mech:{}#", g.mechs[i].id);
    let z = deck_z(g, i) + 0.002;
    let raised = |tris: &[Tri]| tris.iter().flatten().any(|p| p[2] > z);
    if g.mechs[i].kind == MechKind::Gate {
        let tris = drawn_tris(drawn, |name| name.starts_with(&prefix));
        if !tris.is_empty() {
            return if raised(&tris) { tris } else { Vec::new() };
        }
    }
    g.nodes
        .iter()
        .filter(|n| n.name.starts_with(&prefix))
        .filter(|n| raised(&n.tris))
        .flat_map(|n| n.tris.iter().copied())
        .collect()
}

/// `v` without the cabinet (its front and apron art would hide the parts
/// near the front edge from the item-3 cameras). The playfield meshes are
/// left as they are: their order is the renderer's business.
fn no_cabinet(v: &TableVisuals) -> TableVisuals {
    let mut o = v.clone();
    o.cabinet_meshes.clear();
    o
}

/// The balls of `snap` (discs of their projected radius + 3 px).
fn ball_mask(r: &TableRenderer, g: &TableGeom, snap: &FrameStateSnapshot) -> Mask {
    let (w, h) = r.size();
    let mut m = Mask::new(w, h);
    for b in snap.balls() {
        let p = v(b.position_m);
        if let Some(c) = project(r, p) {
            let rad = g.radius(b.profile) * px_per_m(r, p, [1.0, 0.0, 0.0]) + 3.0;
            m = m.or(&Mask::disc(w, h, c, rad));
        }
    }
    m
}

fn frac(m: &Mask, d: &Mask) -> f64 {
    let n = m.count();
    if n == 0 {
        return 0.0;
    }
    m.and(d).count() as f64 / n as f64
}

/// The analytic move check of one mech (item 3): the rest and posed images
/// differ (by more than [`CHANGE_THR`]) only within the rest ∪ posed
/// footprints (dilated 4 px), and at least half of the posed-only region
/// and of the rest-only region changed (by more than [`FOOTPRINT_THR`]).
#[allow(clippy::too_many_arguments)]
fn check_move(
    tag: &str,
    rest_img: &RgbaImage,
    posed_img: &RgbaImage,
    m_rest: &Mask,
    m_posed: &Mask,
    m_occl: &Mask,
    m_balls: &Mask,
    failures: &mut Vec<String>,
) {
    // Balls reflect the scene, so a moved part changes them too: ball
    // pixels are left out of the check.
    let d = changed(rest_img, posed_img, CHANGE_THR).minus(m_balls);
    let d_fp = changed(rest_img, posed_img, FOOTPRINT_THR).minus(m_balls);
    let union = m_rest.or(m_posed).dilate(4);
    let outside = d.minus(&union);
    let hidden = m_occl.dilate(2).or(m_balls);
    let newr = m_posed.erode(2).minus(&m_rest.dilate(2)).minus(&hidden);
    let oldr = m_rest.erode(2).minus(&m_posed.dilate(2)).minus(&hidden);
    let (fn_, fo) = (frac(&newr, &d_fp), frac(&oldr, &d_fp));
    println!(
        "[kp027_spec] {tag}: changed {} px, outside the footprints {} px; posed-only region {} px \
         ({:.0} % changed); rest-only region {} px ({:.0} % changed)",
        d.count(),
        outside.count(),
        newr.count(),
        fn_ * 100.0,
        oldr.count(),
        fo * 100.0
    );
    if d.count() < 30 {
        failures.push(format!(
            "{tag}: the slot moved nothing ({} px changed)",
            d.count()
        ));
        return;
    }
    if outside.count() > 5.max(d.count() / 100) {
        failures.push(format!(
            "{tag}: {} of {} changed px lie outside the rest and posed footprints (the part is \
             not drawn where the slot puts it)",
            outside.count(),
            d.count()
        ));
    }
    if newr.count() < 20 && oldr.count() < 20 {
        failures.push(format!("{tag}: the test move is too small to see"));
    }
    if newr.count() >= 20 && fn_ < 0.5 {
        failures.push(format!(
            "{tag}: only {:.0} % of the posed-only footprint changed (the part is not drawn at \
             its slot pose)",
            fn_ * 100.0
        ));
    }
    if oldr.count() >= 20 && fo < 0.5 {
        failures.push(format!(
            "{tag}: only {:.0} % of the rest-only footprint changed (the part is still drawn at \
             rest)",
            fo * 100.0
        ));
    }
}

/// Item 3 (REQ-VIS-002, SPEC A.5): each mech kind of Sky Deck, Apex
/// Circuit and Feature Lab moves as its slot says: the arm out along
/// `angle_deg`, the plunger rod back, the ring offset, the spinner flap
/// turned 90°, the gate / diverter swung, the cradle swung, the drop
/// target down by its depth. One mech per kind and table (the first in
/// `[[mechs]]` order), from 15° off the table normal, without the cabinet;
/// the mech's own raised details (cover, cap) are masked out of the
/// regions (they hide the parts under them).
#[test]
fn req_vis_002_slots_move_each_mech_kind() {
    let ctx = gpu();
    let mut failures = Vec::new();
    let mut kinds_seen = Vec::new();
    for t in SLOT_TABLES {
        let f = fixture(t);
        let g = f.geom;
        let (w, h) = (256u32, 192u32);
        let rest_slots = f.rest.dynamic_meshes().to_vec();
        let mut done: Vec<MechKind> = Vec::new();
        for i in 0..g.mechs.len().min(64) {
            let m = &g.mechs[i];
            if done.contains(&m.kind) {
                continue;
            }
            let Some(slot) = test_slot(g, i, &rest_slots[i]) else {
                continue;
            };
            done.push(m.kind);
            kinds_seen.push(m.kind);
            let tag = format!("{} {:?} {}", t.dir_name(), m.kind, m.id);
            let mut slots = rest_slots.clone();
            slots[i] = slot;
            let rest = with_slots(&f.rest, &rest_slots);
            let posed = with_slots(&f.rest, &slots);
            let mut r = renderer(ctx, &no_cabinet(&f.visuals), (w, h));
            let (c, rad) = m.sphere;
            let cam = tilted(&r, c, rad * 1.5 + 0.01, 15.0);
            let a = render(ctx, &mut r, cam, &[], &rest);
            let b = render(ctx, &mut r, cam, &[], &posed);
            let m_rest = Mask::of_tris(&r, &above_deck(g, i, rest_tris(g, i, &f.visuals)));
            let m_posed = Mask::of_tris(
                &r,
                &above_deck(g, i, posed_tris(g, i, &f.visuals, &slot, &rest_slots[i])),
            );
            let m_occl = Mask::of_tris(&r, &occluders(g, i, &f.visuals));
            let m_balls = ball_mask(&r, g, &rest);
            let name = format!(
                "slot_{}_{}",
                t.dir_name(),
                m.id.replace([':', '[', ']', '.'], "_")
            );
            save(&a, &format!("{name}_rest"));
            save(&b, &format!("{name}_posed"));
            check_move(
                &tag,
                &a,
                &b,
                &m_rest,
                &m_posed,
                &m_occl,
                &m_balls,
                &mut failures,
            );
        }
    }
    for k in [
        MechKind::Sling,
        MechKind::Bumper,
        MechKind::DropTarget,
        MechKind::Spinner,
        MechKind::Plunger,
        MechKind::NewtonBall,
        MechKind::Diverter,
        MechKind::Kickback,
        MechKind::Gate,
    ] {
        if !kinds_seen.contains(&k) {
            failures.push(format!("no mech of kind {k:?} was checked"));
        }
    }
    assert!(failures.is_empty(), "slot poses:\n{}", failures.join("\n"));
}

/// Item 3 (REQ-VIS-002, visual checklist): a drop target with slot
/// `z = −depth` shows the deck colour over its footprint, a raised one does
/// not. Top-down camera; the deck reference is the same frame with the
/// target sunk 0.5 m (certainly below the playfield). Every drop target of
/// the grey box, Sky Deck and Apex Circuit standing on an opaque deck. A
/// target on a see-through deck (material alpha below 1) is seen through
/// it when dropped, and from above its white top looks the same 20 mm
/// lower: it is reported, not asserted here (the 15° slot test checks it;
/// docs/DECISIONS.md "#108 KP-027 (tester) — Drop targets on a see-through
/// deck").
#[test]
fn req_vis_002_dropped_target_shows_the_deck() {
    let ctx = gpu();
    let mut failures = Vec::new();
    let mut checked = 0;
    for t in [Shipped::Greybox, Shipped::SkyDeck, Shipped::Apex] {
        let f = fixture(t);
        let g = f.geom;
        let mut r = renderer(ctx, &f.visuals, (192, 192));
        let rest_slots = f.rest.dynamic_meshes().to_vec();
        for i in 0..g.mechs.len().min(64) {
            if g.mechs[i].kind != MechKind::DropTarget {
                continue;
            }
            let (lo, hi) = z_range(g, i);
            let depth = hi - lo;
            let at = |z: f64| {
                let mut s = rest_slots.clone();
                s[i] = MeshTransform {
                    position_m: [0.0, 0.0, z as f32],
                    orientation: IDENTITY_QUAT,
                };
                with_slots(&f.rest, &s)
            };
            let (c, rad) = g.mechs[i].sphere;
            let cam = top_down(&r, c, rad * 1.3 + 0.005);
            let raised = render(ctx, &mut r, cam, &[], &at(0.0));
            let dropped = render(ctx, &mut r, cam, &[], &at(-depth));
            let deck = render(ctx, &mut r, cam, &[], &at(-0.5));
            // Diagnostic only: 2 mm deeper than the contract's depth.
            let deeper = render(ctx, &mut r, cam, &[], &at(-depth - 0.002));
            let foot = Mask::of_tris(&r, &rest_tris(g, i, &f.visuals)).erode(2);
            let n = foot.count();
            let tag = format!("{} drop target {}", t.dir_name(), g.mechs[i].id);
            save(
                &raised,
                &format!("drop_{}_{}_raised", t.dir_name(), g.mechs[i].id),
            );
            save(
                &dropped,
                &format!("drop_{}_{}_dropped", t.dir_name(), g.mechs[i].id),
            );
            let clear = deck_alpha(g, i) < 1.0;
            if !clear {
                checked += 1;
            }
            let same = 1.0 - frac(&foot, &changed(&dropped, &deck, 8));
            let moved = frac(&foot, &changed(&dropped, &raised, CHANGE_THR));
            let same_deeper = 1.0 - frac(&foot, &changed(&deeper, &deck, 8));
            let differ = frac(&foot, &changed(&raised, &deck, CHANGE_THR));
            println!(
                "[kp027_spec] {tag}: footprint {n} px; dropped = deck on {:.0} % (2 mm deeper: \
                 {:.0} %), raised differs from deck on {:.0} % (mean |diff| dropped {:.2}, raised \
                 {:.2})",
                same * 100.0,
                same_deeper * 100.0,
                differ * 100.0,
                mean_abs_diff(&dropped, &deck, &foot),
                mean_abs_diff(&raised, &deck, &foot)
            );
            if n < 20 {
                failures.push(format!("{tag}: footprint too small ({n} px)"));
                continue;
            }
            if clear {
                // Seen from above through a see-through deck, a white face
                // 20 mm down looks like the raised one: the drop is checked
                // from 15° by `req_vis_002_slots_move_each_mech_kind`.
                println!(
                    "[kp027_spec] {tag}: on a see-through deck (not asserted here); dropped \
                     differs from raised on {:.0} %",
                    moved * 100.0
                );
            } else if same < 0.95 {
                failures.push(format!(
                    "{tag}: dropped by its depth, only {:.0} % of the footprint shows the deck",
                    same * 100.0
                ));
            }
            if differ < 0.5 {
                failures.push(format!(
                    "{tag}: raised, only {:.0} % of the footprint differs from the deck",
                    differ * 100.0
                ));
            }
        }
    }
    assert!(
        checked >= 4,
        "only {checked} drop targets on an opaque deck checked"
    );
    assert!(
        failures.is_empty(),
        "drop targets:\n{}",
        failures.join("\n")
    );
}

/// Item 3 (REQ-VIS-002, SPEC A.5): identity slots (zero offsets, the
/// published pivots with identity orientation) and `dynamic_mesh_count = 0`
/// draw the rest scene; with `dynamic_mesh_count = k` below the mech count
/// the mechs from `k` on are drawn at rest even when the array holds
/// moved transforms there. Then (D30 b) a luma snapshot of each table with
/// every slot moved.
#[test]
fn req_vis_002_identity_and_unpublished_slots_draw_at_rest() {
    let ctx = gpu();
    let mut failures = Vec::new();
    let mut shots = Vec::new();
    for t in SLOT_TABLES {
        let f = fixture(t);
        let g = f.geom;
        let (w, h) = (240u32, 400u32);
        let mut r = renderer(ctx, &f.visuals, (w, h));
        let (lo, hi) = f.visuals.plan_bounds();
        let centre = [
            f64::from(lo[0] + hi[0]) * 0.5,
            f64::from(lo[1] + hi[1]) * 0.5,
            0.0,
        ];
        let cam = top_down(&r, centre, f64::from(hi[1] - lo[1]) * 0.53);
        let rest_slots = f.rest.dynamic_meshes().to_vec();
        let n = rest_slots.len();
        let mech_count = g.mechs.len().min(MAX_DYNAMIC_MESHES);
        let mut identity: Vec<MeshTransform> = (0..mech_count)
            .map(|i| match pose_rule(g.mechs[i].kind) {
                PoseRule::Offset => MeshTransform::default(),
                PoseRule::Pivot => MeshTransform {
                    position_m: rest_slots[i].position_m,
                    orientation: IDENTITY_QUAT,
                },
                PoseRule::Identity => rest_slots[i],
            })
            .collect();
        let mut posed: Vec<MeshTransform> = (0..mech_count)
            .map(|i| test_slot(g, i, &rest_slots[i]).unwrap_or(rest_slots[i]))
            .collect();
        if t == Shipped::SkyDeck {
            identity.push(MeshTransform::default());
            // Travel 6 mm along the Falcon's 8 mm Y guide. The same
            // nonzero transform must be ignored when its slot is unpublished.
            posed.push(MeshTransform {
                position_m: [0., 0.006, 0.],
                orientation: IDENTITY_QUAT,
            });
        }
        let rest_img = render(ctx, &mut r, cam, &[], &with_slots(&f.rest, &rest_slots));
        let id_img = render(ctx, &mut r, cam, &[], &with_slots(&f.rest, &identity));
        let none_img = render(ctx, &mut r, cam, &[], &with_slots(&f.rest, &[]));
        let all = Mask::new(w, h).not();
        for (what, img) in [
            ("identity slots", &id_img),
            ("dynamic_mesh_count = 0", &none_img),
        ] {
            let d = max_abs_diff(&rest_img, img, &all);
            println!(
                "[kp027_spec] {} {what}: max |diff| to rest {d}",
                t.dir_name()
            );
            if d > 1 {
                failures.push(format!(
                    "{}: {what} render differs from the rest render (max {d}/255)",
                    t.dir_name()
                ));
            }
        }
        // count = k: the first moving mech published moved, the rest of the
        // array moved but unpublished.
        let k = (0..mech_count)
            .find(|&i| test_slot(g, i, &rest_slots[i]).is_some())
            .map_or(1, |i| i + 1);
        let mut partial = with_slots(&f.rest, &posed[..k]);
        partial.dynamic_meshes[k..n].copy_from_slice(&posed[k..n]);
        let mut expect = posed[..k].to_vec();
        expect.extend_from_slice(&rest_slots[k..n]);
        let partial_img = render(ctx, &mut r, cam, &[], &partial);
        let expect_img = render(ctx, &mut r, cam, &[], &with_slots(&f.rest, &expect));
        let d = max_abs_diff(&partial_img, &expect_img, &all);
        println!(
            "[kp027_spec] {}: dynamic_mesh_count = {k} of {n}: max |diff| to the expected {d}",
            t.dir_name()
        );
        if d > 1 {
            failures.push(format!(
                "{}: with dynamic_mesh_count = {k} the unpublished mechs are not drawn at rest \
                 (max {d}/255)",
                t.dir_name()
            ));
        }
        let all_img = render(ctx, &mut r, cam, &[], &with_slots(&f.rest, &posed));
        if t == Shipped::SkyDeck {
            let mechs_only = with_slots(&f.rest, &posed[..mech_count]);
            let without_falcon_motion = render(ctx, &mut r, cam, &[], &mechs_only);
            if changed(&without_falcon_motion, &all_img, CHANGE_THR).count() == 0 {
                failures.push("Sky Deck: publishing the displaced Falcon changed no pixels".into());
            }
        }
        let moved = changed(&rest_img, &all_img, CHANGE_THR).count();
        if moved < 100 {
            failures.push(format!(
                "{}: moving every slot changed only {moved} px",
                t.dir_name()
            ));
        }
        save(&rest_img, &format!("table_{}_rest", t.dir_name()));
        save(&all_img, &format!("table_{}_all_slots_moved", t.dir_name()));
        shots.push((format!("table_{}_all_slots_moved", t.dir_name()), all_img));
    }
    assert!(
        failures.is_empty(),
        "analytic checks before the snapshots:\n{}",
        failures.join("\n")
    );
    for (name, img) in shots {
        regression_snapshot(ctx, &img, &name);
    }
}

/// Item 2 (acceptance criterion 1, REQ-VIS-002): the bat the renderer
/// draws at a flipper contact is the physics bat. From Apex Circuit bot
/// game 0, flipper contacts with the bat at least 0.3 rad up; each frame
/// (balls removed) against the same frame with that bat at rest: every
/// changed pixel lies within 1 mm (at the camera's scale) of the bat
/// posed by independent maths (rotated about the pivot about
/// `surface_normal` by `angle_rad`, moved by `zipper_offset_m`) or of the
/// rest bat; the maths-posed footprint changed (the bat is drawn there)
/// and the rest footprint changed (it reverted to the deck).
#[test]
fn req_vis_002_rendered_bat_matches_the_physics_pose() {
    let ctx = gpu();
    let t = Shipped::Apex;
    let f = fixture(t);
    let g = f.geom;
    let hits = on_big_stack(move || {
        let mut keep = Keep {
            flipper_hits: 400,
            ..Keep::default()
        };
        let mut m = games::Metrics::default();
        games::play_game(t, 0, 60_000, &Perturb::default(), &mut m, &mut keep);
        keep.hits
    });
    let mut picked = Vec::new();
    for h in &hits {
        let st = g.bat_state(h.bat, &h.snap).expect("bat state");
        if st.angle_rad.abs() >= 0.3 && picked.iter().filter(|(b, _)| *b == h.bat).count() < 2 {
            picked.push((h.bat, h.snap));
        }
        if picked.len() >= 4 {
            break;
        }
    }
    assert!(
        picked.len() >= 2,
        "only {} raised-bat flipper contacts in the first minute of Apex game 0",
        picked.len()
    );
    let (w, h) = (320u32, 320u32);
    let mut r = renderer(ctx, &f.visuals, (w, h));
    let mut failures = Vec::new();
    for (n, (bi, snap)) in picked.iter().enumerate() {
        let bat = &g.bats[*bi];
        let mut a_snap = *snap;
        a_snap.ball_count = 0;
        let st = *g.bat_state(*bi, &a_snap).unwrap();
        let mut b_snap = a_snap;
        for fs in b_snap.flippers.iter_mut() {
            if fs.id == st.id {
                fs.angle_rad = 0.0;
                fs.zipper_offset_m = 0.0;
            }
        }
        let rest_st = *g.bat_state(*bi, &b_snap).unwrap();
        let mid = bat.direction(&{
            let mut m = st;
            m.angle_rad *= 0.5;
            m
        });
        let centre = add(bat.pivot, scale(mid, bat.length_m * 0.45));
        let cam = top_down(&r, centre, bat.length_m * 0.75);
        let a = render(ctx, &mut r, cam, &[], &a_snap);
        let b = render(ctx, &mut r, cam, &[], &b_snap);
        let tris = |s: &pin_core::snapshot::FlipperState| -> Vec<Tri> {
            bat.nodes
                .iter()
                .flat_map(|&k| g.nodes[k].tris.iter())
                .map(|tr| tr.map(|p| bat.pose(s, p)))
                .collect()
        };
        let m_pose = Mask::of_tris(&r, &tris(&st));
        let m_rest = Mask::of_tris(&r, &tris(&rest_st));
        let mm = px_per_m(&r, bat.pivot, [1.0, 0.0, 0.0]) * 1e-3;
        let k = mm.ceil() as i64;
        let d = changed(&a, &b, 12);
        let within = m_pose.or(&m_rest).dilate(k);
        let outside = d.minus(&within);
        let newr = m_pose.erode(k).minus(&m_rest.dilate(k));
        let oldr = m_rest.erode(k).minus(&m_pose.dilate(k));
        let (fn_, fo) = (frac(&newr, &d), frac(&oldr, &d));
        let tag = format!(
            "{} bat {} at {:.3} rad (tick {})",
            t.dir_name(),
            bat.name,
            st.angle_rad,
            snap.tick
        );
        println!(
            "[kp027_spec] {tag}: 1 mm = {mm:.2} px; changed {} px, {} beyond 1 mm of the maths \
             pose; posed-only {} px ({:.0} % changed); rest-only {} px ({:.0} % changed)",
            d.count(),
            outside.count(),
            newr.count(),
            fn_ * 100.0,
            oldr.count(),
            fo * 100.0
        );
        save(&a, &format!("bat_{n}_{}_contact", bat.name));
        save(&b, &format!("bat_{n}_{}_rest", bat.name));
        if outside.count() > 3 + d.count() / 200 {
            failures.push(format!(
                "{tag}: {} of {} changed px lie more than 1 mm from the maths bat pose",
                outside.count(),
                d.count()
            ));
        }
        if newr.count() < 50 || fn_ < 0.75 {
            failures.push(format!(
                "{tag}: the bat is not drawn at the physics pose ({:.0} % of {} px changed)",
                fn_ * 100.0,
                newr.count()
            ));
        }
        if oldr.count() >= 50 && fo < 0.75 {
            failures.push(format!(
                "{tag}: the rest footprint did not revert ({:.0} % of {} px changed)",
                fo * 100.0,
                oldr.count()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "rendered bats:\n{}",
        failures.join("\n")
    );
}

fn finite_or_any() -> impl Strategy<Value = f32> {
    prop_oneof![
        8 => -2.0f32..2.0,
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
        1 => Just(0.0f32),
        1 => any::<f32>(),
    ]
}

fn any_slot() -> impl Strategy<Value = MeshTransform> {
    (
        [finite_or_any(), finite_or_any(), finite_or_any()],
        [
            finite_or_any(),
            finite_or_any(),
            finite_or_any(),
            finite_or_any(),
        ],
    )
        .prop_map(|(p, q)| MeshTransform {
            position_m: p,
            orientation: q,
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 12,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Item 8 (R11, REQ-VIS-002): random slot values for every mech of
    /// Feature Lab and Sky Deck (finite and non-finite, any quaternion, any
    /// `dynamic_mesh_count` up to 64) never panic the renderer, and leave
    /// nothing behind: the rest frame rendered right after is the rest
    /// frame rendered before (no non-finite value stuck in the GPU state;
    /// 8-bit pixels cannot hold a NaN, so this is the non-finite-pixel
    /// check).
    #[test]
    fn req_vis_002_random_slots_never_break_the_renderer(
        slots in proptest::collection::vec(any_slot(), 64),
        count in 0u8..=64,
        table in 0usize..2,
    ) {
        let ctx = gpu();
        let t = [Shipped::FeatureLab, Shipped::SkyDeck][table];
        let f = fixture(t);
        let r = cached_renderer(t, f);
        let mut r = r.lock().unwrap();
        let (lo, hi) = f.visuals.plan_bounds();
        let centre = [
            f64::from(lo[0] + hi[0]) * 0.5,
            f64::from(lo[1] + hi[1]) * 0.5,
            0.0,
        ];
        let cam = top_down(&r, centre, f64::from(hi[1] - lo[1]) * 0.53);
        let before = render(ctx, &mut r, cam, &[], &f.rest);
        let mut s = with_slots(&f.rest, &slots[..usize::from(count)]);
        s.dynamic_meshes.copy_from_slice(&slots);
        let img = render(ctx, &mut r, cam, &[], &s);
        prop_assert_eq!(img.pixels.len(), (img.width * img.height * 4) as usize);
        let after = render(ctx, &mut r, cam, &[], &f.rest);
        let all = Mask::new(before.width, before.height).not();
        let d = max_abs_diff(&before, &after, &all);
        prop_assert!(d <= 1, "{}: the rest frame changed by {}/255 after random slots", t.dir_name(), d);
    }
}

fn cached_renderer(t: Shipped, f: &'static Fixture) -> &'static std::sync::Mutex<TableRenderer> {
    static R: [OnceLock<std::sync::Mutex<TableRenderer>>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let i = spec_kp027_support::ALL
        .iter()
        .position(|&x| x == t)
        .unwrap();
    R[i].get_or_init(|| std::sync::Mutex::new(renderer(gpu(), &f.visuals, (120, 200))))
}
