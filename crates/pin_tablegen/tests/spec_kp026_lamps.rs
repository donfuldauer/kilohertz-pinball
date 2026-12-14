//! REQ-VIS-004 (SPEC §7.4, issue #107 brief requirement 4), Independent
//! Tester, black box: each `[[lamps]]` entry with a `position` is drawn as
//! `visual:lamp:<id>` (owner `lamp:<id>`, layer 0): a GI bulb of the bound
//! `gi_bulb` part (default 10 × 20 mm), a flasher dome of the bound
//! `flasher_dome` part (default 38 × 30 mm), both `lamp_lens`, with plan
//! bounds `diameter` wide centred on the lamp and `height` tall from the
//! lamp's z; an insert with a bound `insert` part as a lens of its `size`
//! whose top is `lift` (default 0.1 mm) above the lamp's z, `insert_lens`;
//! an insert without a part, a lamp without `position` and a
//! `tablegen:backbox.` lamp get no node and no error. A bulb moved 1 mm
//! fails the same oracle.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::StyleFields;
use pin_core::schema::table::{LampDef, LampKind, LampResponse};

/// The bounds problems of a bulb or dome: plan centre within 0.5 mm of the
/// lamp, plan size = `diameter` and z from the lamp's z to z + `height`
/// within 0.5 mm.
fn bulb_problems(id: &str, v: &[V3], pos: V3, diameter: f64, height: f64) -> Vec<String> {
    if v.is_empty() {
        return vec![format!("`visual:lamp:{id}` missing")];
    }
    let b = Aabb::of(v);
    let c = b.centre();
    let s = b.size();
    let mut bad = Vec::new();
    if (c[0] - pos[0]).abs() > TOL_MM || (c[1] - pos[1]).abs() > TOL_MM {
        bad.push(format!("`{id}`: plan centre {c:?}, lamp at {pos:?}"));
    }
    if (s[0] - diameter).abs() > TOL_MM || (s[1] - diameter).abs() > TOL_MM {
        bad.push(format!(
            "`{id}`: plan {:.3} × {:.3} mm, diameter {diameter}",
            s[0], s[1]
        ));
    }
    if (b.lo[2] - pos[2]).abs() > TOL_MM || (b.hi[2] - (pos[2] + height)).abs() > TOL_MM {
        bad.push(format!(
            "`{id}`: z {:.3}..{:.3} mm, want {}..{}",
            b.lo[2],
            b.hi[2],
            pos[2],
            pos[2] + height
        ));
    }
    bad
}

/// The problems of an insert lens: plan centre within 0.5 mm of the lamp,
/// plan size = `size` within 0.5 mm (`square`; else only the longer side,
/// the layout `[[inserts]]` `rect` convention being `size` × `size` / 2:
/// DECISIONS "#107 tester — Insert lens size"), top = z + `lift` within
/// 0.05 mm.
fn lens_problems(id: &str, v: &[V3], pos: V3, size: f64, lift: f64, square: bool) -> Vec<String> {
    if v.is_empty() {
        return vec![format!("`visual:lamp:{id}` missing")];
    }
    let b = Aabb::of(v);
    let c = b.centre();
    let s = b.size();
    let mut bad = Vec::new();
    if (c[0] - pos[0]).abs() > TOL_MM || (c[1] - pos[1]).abs() > TOL_MM {
        bad.push(format!("`{id}`: plan centre {c:?}, lamp at {pos:?}"));
    }
    let (long, short) = (max_f64(s[0], s[1]), min_f64(s[0], s[1]));
    let fits = if square {
        (s[0] - size).abs() <= TOL_MM && (s[1] - size).abs() <= TOL_MM
    } else {
        (long - size).abs() <= TOL_MM && short > 0.0
    };
    if !fits {
        bad.push(format!(
            "`{id}`: plan {:.3} × {:.3} mm, size {size}",
            s[0], s[1]
        ));
    }
    if (b.hi[2] - (pos[2] + lift)).abs() > 0.05 {
        bad.push(format!(
            "`{id}`: top at {:.4} mm, want {} (lift {lift})",
            b.hi[2],
            pos[2] + lift
        ));
    }
    bad
}

fn lamp_pos(g: &pin_tablegen::layout::GeneratedTable, id: &str) -> V3 {
    f64v(
        g.table
            .lamps
            .iter()
            .find(|l| l.id == id)
            .unwrap()
            .position
            .unwrap(),
    )
}

fn verts(scene: &GltfScene, id: &str) -> Vec<V3> {
    node_vertices(scene, &format!("visual:lamp:{id}"))
}

/// REQ-VIS-004 (brief requirement 4): bulbs and domes, bound and default,
/// at and below the playfield, with `lamp_lens` and the contract extras.
#[test]
fn req_vis_004_gi_bulbs_and_flasher_domes_follow_part_and_position() {
    let g = generated();
    let scene = scene_of(&g.glb, "bulbs");
    let raw = raw_nodes(&g.glb);
    let mut bad = Vec::new();
    for (id, d, h) in [
        ("gi_a", 12.0, 18.0),
        ("gi_def", 10.0, 20.0),
        ("gi_sunk", 10.0, 20.0),
        ("fl_a", 40.0, 25.0),
        ("fl_def", 38.0, 30.0),
    ] {
        let n = format!("visual:lamp:{id}");
        bad.extend(node_contract(&scene, &raw, &n, &format!("lamp:{id}"), 0));
        bad.extend(bulb_problems(
            id,
            &verts(&scene, id),
            lamp_pos(&g, id),
            d,
            h,
        ));
        for m in nodes(&scene, &n) {
            if material_name(&scene, m) != Some("lamp_lens") {
                bad.push(format!(
                    "`{n}`: material {:?}, want `lamp_lens`",
                    material_name(&scene, m)
                ));
            }
        }
    }
    assert!(bad.is_empty(), "bulbs and domes:\n{}", bad.join("\n"));
}

/// REQ-VIS-004 (brief requirement 4): insert lenses of the bound `insert`
/// parts (round 18 mm with lift 0.5; rectangle 20 mm with the default lift
/// 0.1), `insert_lens`; an insert lamp without a part has no node.
#[test]
fn req_vis_004_insert_lenses_follow_size_lift_and_position() {
    let g = generated();
    let scene = scene_of(&g.glb, "inserts");
    let raw = raw_nodes(&g.glb);
    let mut bad = Vec::new();
    for (id, size, lift, square) in [("ins_a", 18.0, 0.5, true), ("ins_b", 20.0, 0.1, false)] {
        let n = format!("visual:lamp:{id}");
        bad.extend(node_contract(&scene, &raw, &n, &format!("lamp:{id}"), 0));
        bad.extend(lens_problems(
            id,
            &verts(&scene, id),
            lamp_pos(&g, id),
            size,
            lift,
            square,
        ));
        for m in nodes(&scene, &n) {
            if material_name(&scene, m) != Some("insert_lens") {
                bad.push(format!(
                    "`{n}`: material {:?}, want `insert_lens`",
                    material_name(&scene, m)
                ));
            }
        }
    }
    if has(&scene, "visual:lamp:ins_c") {
        bad.push("`visual:lamp:ins_c` (an insert without a part) must not exist".into());
    }
    assert!(bad.is_empty(), "insert lenses:\n{}", bad.join("\n"));
}

/// REQ-VIS-004 (brief requirement 4, "several values"): the bound bulb's
/// and dome's `diameter` and `height` swept; the drawing follows each.
#[test]
fn req_vis_004_bulb_and_dome_sizes_sweep() {
    let l = layout();
    let mut bad = Vec::new();
    for (d, h) in [(5.0f32, 8.0f32), (12.0, 18.0), (30.0, 40.0), (0.5, 0.5)] {
        let mut t = base_table();
        for p in t
            .parts
            .iter_mut()
            .filter(|p| p.id == "bulb_a" || p.id == "dome_a")
        {
            p.overrides = Some(StyleFields {
                diameter: Some(d),
                height: Some(h),
                ..StyleFields::default()
            });
        }
        let g = match pin_tablegen::layout::generate(&l, &t) {
            Ok(g) => g,
            Err(e) => {
                bad.push(format!("{d} × {h}: generate: {e}"));
                continue;
            }
        };
        let scene = scene_of(&g.glb, "sweep");
        for id in ["gi_a", "fl_a"] {
            for p in bulb_problems(
                id,
                &verts(&scene, id),
                lamp_pos(&g, id),
                f64::from(d),
                f64::from(h),
            ) {
                bad.push(format!("{d} × {h}: {p}"));
            }
        }
    }
    assert!(bad.is_empty(), "bulb sizes:\n{}", bad.join("\n"));
}

/// REQ-VIS-004 (brief requirement 4): lamps without `position` (a GI
/// lamp, the backglass flasher) get no node and no error; a
/// `tablegen:backbox.` lamp with a position gets none either; no other
/// `visual:lamp:` node exists than those of lamps with a position.
#[test]
fn req_vis_004_lamps_without_position_and_backbox_lamps_are_skipped() {
    let mut t = base_table();
    t.lamps.push(LampDef {
        id: "tablegen:backbox.flash_1".into(),
        number: 60,
        kind: LampKind::Flasher,
        color: None,
        response: LampResponse::default(),
        position: Some([200.0, 500.0, 0.0]),
        radius: None,
    });
    let g = gen_ok(&layout(), &t);
    let scene = scene_of(&g.glb, "skipped");
    let mut bad = Vec::new();
    for m in &scene.meshes {
        if let Some(rest) = m.name.strip_prefix("visual:lamp:") {
            let id = rest.split('#').next().unwrap();
            let lamp = g.table.lamps.iter().find(|l| l.id == id);
            if lamp.is_none_or(|l| l.position.is_none() || l.id.starts_with("tablegen:backbox.")) {
                bad.push(format!("`{}` must not exist", m.name));
            }
        }
        if m.name.contains("tablegen:backbox.") {
            bad.push(format!("`{}` draws a backbox lamp", m.name));
        }
    }
    for id in ["gi_nopos", "backglass_logo"] {
        if has(&scene, &format!("visual:lamp:{id}")) {
            bad.push(format!("`visual:lamp:{id}` must not exist"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The oracle can fail (brief "TESTS REQUIRED"): `gi_a`'s bulb moved 1 mm
/// along x, or along z, and an insert lens lifted 1 mm, fail.
#[test]
fn req_vis_004_lamp_oracle_rejects_a_1mm_move() {
    let g = generated();
    let scene = scene_of(&g.glb, "negative");
    let v = verts(&scene, "gi_a");
    let pos = lamp_pos(&g, "gi_a");
    assert!(
        bulb_problems("gi_a", &v, pos, 12.0, 18.0).is_empty(),
        "the clean bulb must pass"
    );
    for d in [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]] {
        let moved: Vec<V3> = v.iter().map(|p| add(*p, d)).collect();
        assert!(
            !bulb_problems("gi_a", &moved, pos, 12.0, 18.0).is_empty(),
            "moved {d:?}"
        );
    }
    let v = verts(&scene, "ins_a");
    let pos = lamp_pos(&g, "ins_a");
    assert!(
        lens_problems("ins_a", &v, pos, 18.0, 0.5, true).is_empty(),
        "the clean lens must pass"
    );
    let lifted: Vec<V3> = v.iter().map(|p| add(*p, [0.0, 0.0, 1.0])).collect();
    assert!(!lens_problems("ins_a", &lifted, pos, 18.0, 0.5, true).is_empty());
}
