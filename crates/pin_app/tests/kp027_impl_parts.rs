//! #108 KP-027 Implementer integration tests (GPU-free): the generated
//! part nodes of real bundles are bound to their slots and flippers once
//! each (SPEC §7.4 REQ-VIS-001, REQ-VIS-002; Appendix A.5), the posed bat
//! is the solver's bat at the published angle within 1 mm over bot play,
//! the backbox scene is loaded and placed (Subphase 5.5), and the backbox
//! scene loader survives random bytes (R11).

mod apex_support;
mod feature_lab_support;
mod support;

use pin_app::orchestrator::{TableVisuals, ValidatedTable, load_checked, validate_table};
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::SimConfig;
use pin_sim::autoplay::{Bot, SkillLevel, TableInfo};
use std::path::{Path, PathBuf};

type Mat4 = [[f32; 4]; 4];

fn apply(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
}

fn checked(dir: &Path) -> (ValidatedTable, TableVisuals) {
    let dir = dir.to_path_buf();
    support::on_big_stack(move || {
        let c = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let v = TableVisuals::of(&c);
        (c, v)
    })
}

fn bundles() -> [(&'static str, PathBuf); 3] {
    [
        ("greybox", support::greybox_bundle().to_path_buf()),
        ("apex", apex_support::apex_bundle().to_path_buf()),
        ("feature_lab", feature_lab_support::bundle().to_path_buf()),
    ]
}

/// REQ-VIS-001 / REQ-VIS-002 / A.5: every `mech:<id>.<part>` node is bound
/// to the slot of `<id>` (its `[[mechs]]` index, below the published
/// `dynamic_mesh_count` after a short run); every `visual:flipper:<id>`
/// node to its flipper; every part node is one mesh, drawn once; every
/// playfield flipper has exactly one bat body; no backbox flipper is drawn
/// on the playfield.
#[test]
fn req_vis_001_002_part_nodes_are_bound_once() {
    for (name, dir) in bundles() {
        let (c, v) = checked(&dir);
        let mechs = &c.table.manifest.mechs;
        let mut sim = load_checked(&c, SimConfig::default()).expect("load");
        sim.advance(200);
        let snap = *sim.snapshot();
        assert_eq!(
            usize::from(snap.dynamic_mesh_count),
            mechs.len().min(64),
            "{name}"
        );
        let mut names: Vec<&str> = v
            .meshes
            .iter()
            .map(|m| m.name.as_str())
            .filter(|n| n.starts_with("mech:") || n.starts_with("visual:"))
            .collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n, "{name}: a part node is in meshes twice");
        let mut mech_nodes = 0;
        let mut bodies = vec![0usize; v.flippers.len()];
        for (i, m) in v.meshes.iter().enumerate() {
            let b = v.parts.binding(i);
            if let Some(rest) = m.name.strip_prefix("mech:") {
                mech_nodes += 1;
                let slot = b
                    .and_then(|b| b.slot())
                    .unwrap_or_else(|| panic!("{name}: {} is not bound", m.name));
                let id = rest.rsplit_once('.').unwrap().0;
                assert_eq!(mechs[slot].id, id, "{name}: {}", m.name);
                assert!(slot < snap.dynamic_meshes().len(), "{name}: {}", m.name);
            } else if let Some(rest) = m.name.strip_prefix("visual:flipper:") {
                let f = b
                    .and_then(|b| b.flipper())
                    .unwrap_or_else(|| panic!("{name}: {} is not bound", m.name));
                let id = rest.split('#').next().unwrap();
                let want = c
                    .table
                    .ids
                    .entries(pin_assets::IdKind::Flipper)
                    .iter()
                    .find(|(n, _)| n == id)
                    .map(|&(_, i)| usize::from(i));
                assert_eq!(Some(f), want, "{name}: {}", m.name);
                if b.unwrap().is_bat_body() {
                    bodies[f] += 1;
                }
            } else if m.name.starts_with("visual:") {
                assert!(b.is_none(), "{name}: static {} is bound", m.name);
            }
        }
        assert!(mech_nodes > 0, "{name}: no mech node");
        for g in &v.parts.generated {
            if g.body {
                bodies[g.flipper] += 1;
            }
        }
        for (id, idx) in c.table.ids.entries(pin_assets::IdKind::Flipper) {
            let want = usize::from(!id.starts_with("tablegen:backbox."));
            assert_eq!(bodies[usize::from(*idx)], want, "{name}: flipper {id}");
        }
        // A hidden node's surface is drawn by its visual node.
        for (i, m) in v.meshes.iter().enumerate() {
            if v.parts.binding(i).is_some_and(|b| b.is_hidden()) {
                let has_visual = v
                    .meshes
                    .iter()
                    .any(|o| o.name == format!("visual:{}", m.name));
                let bound = pin_tablegen::parts::is_mech_bound(mechs, &m.name);
                assert!(has_visual || bound, "{name}: {} hidden", m.name);
            }
        }
        // Holes: one per vuk.
        let vuks = mechs
            .iter()
            .filter(|m| m.kind == pin_core::schema::table::MechKind::Vuk)
            .count();
        assert_eq!(v.parts.holes.len(), vuks, "{name}");
    }
}

/// The posed vertices of table mesh `i` in `snap` (table frame).
fn posed(v: &TableVisuals, i: usize, snap: &FrameStateSnapshot) -> Vec<[f32; 3]> {
    let pose = v.parts.pose(i, snap, &v.flippers).expect("drawn");
    let m = &v.meshes[i];
    m.positions
        .iter()
        .map(|&p| apply(&pose, apply(&m.model, p)))
        .collect()
}

// Every added contour must follow the posed solver outline, even on
// raised and sliding bats. Measure in the solver frame, independently
// of the transform applied to the rendered mesh.
fn check_cap(points: &[[f32; 3]], body: &pin_tablegen::parts::PartMesh, n: usize) {
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cap = 8 * n; // two strips of side quads, then the upper face
    let up = body.normals[cap];
    // Seven profiled rings with a separate normal on each face.
    assert_eq!(points.len(), 14 * n);
    let mut deepest = 0f32;
    for (k, edge) in body.positions[cap..cap + n].iter().enumerate() {
        let left = body.normals[4 * ((k + n - 1) % n)];
        let right = body.normals[4 * k];
        let inward = std::array::from_fn(|a| -left[a] - right[a]);
        let inward = inward.map(|x| x / dot(inward, inward).sqrt());
        for ring in points.chunks_exact(n) {
            let delta = std::array::from_fn(|a| ring[k][a] - edge[a]);
            let depth = dot(inward, delta);
            let height = dot(up, delta);
            let residual: [f32; 3] =
                std::array::from_fn(|a| delta[a] - inward[a] * depth - up[a] * height);
            assert!((0.0..=0.0036).contains(&depth));
            assert!((-0.00134..=0.00001).contains(&height));
            assert!(dot(residual, residual) < 1.0e-8);
            deepest = deepest.max(depth);
        }
    }
    assert!(deepest > 0.0035);
}

/// REQ-VIS-002 (acceptance: flipper contacts within 1 mm of the drawn bat):
/// over bot play on Apex Circuit, every drawn bat body (the rest node posed
/// by the published angle and zipper offset) is the solver's bat at that
/// angle (`flipper_visual`) within 0.1 mm, vertex for vertex.
#[test]
fn req_vis_002_drawn_bat_is_the_solver_bat_in_bot_play() {
    let dir = apex_support::apex_bundle().to_path_buf();
    support::on_big_stack(move || {
        let (c, v) = checked(&dir);
        let info = TableInfo::load(&dir).expect("table info");
        let mut sim = load_checked(&c, SimConfig::default()).expect("load");
        let mut bot = Bot::new(7, SkillLevel::Expert).with_table(&info);
        let bodies: Vec<(usize, usize)> = (0..v.meshes.len())
            .filter_map(|i| {
                let b = v.parts.binding(i)?;
                b.is_bat_body().then(|| (i, b.flipper().unwrap()))
            })
            .collect();
        assert!(!bodies.is_empty());
        let mut checked_frames = 0;
        let mut moved = 0;
        let mut worst = 0.0f32;
        while sim.tick() < 20_000 {
            bot.tick(&mut sim);
            sim.advance(1);
            if !sim.tick().is_multiple_of(37) {
                continue;
            }
            let snap = *sim.snapshot();
            for &(i, f) in &bodies {
                let st = snap
                    .flippers()
                    .iter()
                    .find(|s| usize::from(s.id.0) == f)
                    .expect("flipper state");
                let cfg = &c.table.flippers[f];
                let deg = cfg.rest_angle_deg + st.angle_rad.to_degrees();
                let slide_mm = st.zipper_offset_m * 1.0e3;
                let want =
                    pin_tablegen::parts::flipper_visual(cfg, deg, slide_mm).expect("solver bat");
                let edges = want.silhouette_mm.len();
                let want = want.bat;
                let got = posed(&v, i, &snap);
                assert_eq!(got.len(), want.positions.len() + 14 * edges);
                let (got, cap) = got.split_at(want.positions.len());
                check_cap(cap, &want, edges);
                for (g, w) in got.iter().zip(&want.positions) {
                    let d = (0..3).map(|k| (g[k] - w[k]).powi(2)).sum::<f32>().sqrt();
                    worst = worst.max(d);
                }
                if st.angle_rad.abs() > 0.1 {
                    moved += 1;
                }
            }
            checked_frames += 1;
        }
        eprintln!("bat check: {checked_frames} frames, {moved} raised bats, worst {worst:e} m");
        assert!(worst < 1.0e-4, "drawn bat {worst} m from the solver bat");
        assert!(moved > 0, "the bot never raised a bat");
    });
}

/// Subphase 5.5: the Feature Lab backbox scene is loaded, its bat bound to
/// flipper `tablegen:backbox.flippers[0]`, and its placement recovers the
/// layout's backbox origin `(257, 900, 110)` mm within 0.5 mm.
#[test]
fn subphase_5_5_backbox_scene_loaded_and_placed() {
    let (c, v) = checked(feature_lab_support::bundle());
    let bb = v.parts.backbox.as_ref().expect("backbox scene loaded");
    assert!(!bb.scene.meshes.is_empty());
    assert_eq!(bb.layer, 4);
    assert_eq!(bb.bats.len(), 1);
    let bat = &bb.bats[0];
    let id = c
        .table
        .ids
        .entries(pin_assets::IdKind::Flipper)
        .iter()
        .find(|(_, i)| usize::from(*i) == bat.flipper)
        .map(|(n, _)| n.clone())
        .unwrap();
    assert_eq!(id, "tablegen:backbox.flippers[0]");
    assert_eq!(bb.scene.meshes[bat.mesh].name, "backbox.flippers[0]");
    let p = bb.placement.expect("placement");
    for (k, want) in [0.257f32, 0.900, 0.110].into_iter().enumerate() {
        assert!(
            (p.origin_m[k] - want).abs() < 5.0e-4,
            "origin {:?}",
            p.origin_m
        );
    }
    // The bat's normal in the backbox frame faces the glass (−y).
    let n = bat.outline.normal;
    assert!((n[1] + 1.0).abs() < 1e-4, "{n:?}");
    assert!(
        !v.warnings.iter().any(|w| w.contains("backbox")),
        "{:?}",
        v.warnings
    );
}

/// R11: a backbox scene of random bytes (bounded, seeded) is a warning and
/// no backbox, never a panic.
#[test]
fn r11_random_backbox_scene_is_a_warning() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for case in 0..6 {
        let dir = feature_lab_support::bundle_copy(&format!("kp027_bb_{case}"));
        let len = (next() % 2048) as usize;
        let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if case % 2 == 1 && bytes.len() > 12 {
            bytes[..8].copy_from_slice(b"glTF\x02\x00\x00\x00");
            bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        }
        std::fs::write(dir.join("backbox.glb"), &bytes).unwrap();
        let d = dir.clone();
        let out = support::on_big_stack(move || {
            validate_table(&d).map(|c| {
                let v = TableVisuals::of(&c);
                (v.parts.backbox.is_some(), v.warnings)
            })
        });
        match out {
            Ok((has, warnings)) => {
                assert!(!has, "case {case}: random bytes gave a backbox");
                assert!(
                    warnings.iter().any(|w| w.contains("backbox")),
                    "case {case}: {warnings:?}"
                );
            }
            // The bundle validator may refuse it first: also not a panic.
            Err(e) => eprintln!("case {case}: refused: {e}"),
        }
    }
}
