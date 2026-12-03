//! REQ-VIS-001 (SPEC §7.4, issue #107 brief requirement 2), Independent
//! Tester, black box: a wireform bound (through `ramps[i]`) to a
//! `plastic_ramp` part gets `#floor`, `#wall_left`, `#wall_right` and
//! `#flap` detail nodes. In the frame of the physics wireform (centre line,
//! normal "up" and binormal along which the rails lie, built as the loader
//! builds it) the floor's top lies within 0.5 mm of the rail plane, it
//! spans the part's `width` centred on the centre line (also when the width
//! is less than the gauge) and runs the whole spline; each wall stands on
//! one side of the floor's edge, `height` above the floor and `thickness`
//! thick within 0.5 mm; the flap is at the spline start. All have the
//! ramp's `collision_layer`, `visual_of` = the spline id, `collider: false`
//! and the part's material. A floor moved 1 mm or a wall of the wrong
//! height fails the same oracle.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::StyleFields;
use pin_core::schema::{LayoutManifest, TableManifest};

/// Frame coordinates of a node's vertices: (sample index, binormal offset,
/// normal offset).
fn coords(scene: &GltfScene, name: &str, s: &[RailSample]) -> Vec<(usize, f64, f64)> {
    node_vertices(scene, name)
        .into_iter()
        .map(|v| frame_coords(v, s))
        .collect()
}

fn range(v: impl Iterator<Item = f64>) -> (f64, f64) {
    v.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
        (min_f64(lo, x), max_f64(hi, x))
    })
}

/// The ramp checks of brief requirement 2 for the plastic ramp on
/// wireform `id` (`dz` mm added to the floor's vertices, `wall_scale`
/// applied to the walls' normal offsets: the negative tests).
fn ramp_problems(
    tag: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
    glb: &[u8],
    id: &str,
    floor_shift: V3,
    wall_scale: f64,
) -> Vec<String> {
    let scene = scene_of(glb, tag);
    let raw = raw_nodes(glb);
    let def = table.splines.iter().find(|s| s.id == id).unwrap();
    let st = wire_style(layout, table, id)
        .ramp
        .unwrap_or_else(|| panic!("`{id}` has no plastic ramp part"));
    let s = rail_samples(&physics_wireform(def).unwrap());
    let last = s.len() - 1;
    let (half, h, thk) = (st.width / 2.0, st.height, st.thickness);
    let mut bad = Vec::new();
    for d in ["floor", "wall_left", "wall_right", "flap"] {
        let n = format!("visual:{id}#{d}");
        for p in node_contract(&scene, &raw, &n, id, def.layer) {
            bad.push(format!("{tag}: {p}"));
        }
        for m in nodes(&scene, &n) {
            if material_name(&scene, m) != Some(st.material.as_str()) {
                bad.push(format!(
                    "{tag}: `{n}` material {:?}, want `{}`",
                    material_name(&scene, m),
                    st.material
                ));
            }
        }
    }
    if !bad.is_empty() {
        return bad;
    }

    // Floor.
    let floor: Vec<(usize, f64, f64)> = node_vertices(&scene, &format!("visual:{id}#floor"))
        .into_iter()
        .map(|v| frame_coords(add(v, floor_shift), &s))
        .collect();
    let (b_lo, b_hi) = range(floor.iter().map(|c| c.1));
    let (n_lo, n_hi) = range(floor.iter().map(|c| c.2));
    let (i_lo, i_hi) = floor
        .iter()
        .fold((usize::MAX, 0), |(a, b), c| (a.min(c.0), b.max(c.0)));
    let top = n_hi;
    if top.abs() > TOL_MM {
        bad.push(format!(
            "{tag} `{id}#floor`: top {top:.3} mm off the rail plane"
        ));
    }
    if n_lo < -thk - TOL_MM {
        bad.push(format!(
            "{tag} `{id}#floor`: reaches {n_lo:.3} mm below the rail plane (thickness {thk})"
        ));
    }
    if b_hi > half + TOL_MM
        || b_lo < -half - TOL_MM
        || b_hi < half - TOL_MM
        || b_lo > -half + TOL_MM
    {
        bad.push(format!(
            "{tag} `{id}#floor`: spans {b_lo:.3}..{b_hi:.3} mm across, want ±{half} (width {})",
            st.width
        ));
    }
    if i_lo > 2 || i_hi + 3 < last {
        bad.push(format!(
            "{tag} `{id}#floor`: covers samples {i_lo}..{i_hi} of 0..{last} (not the whole spline)"
        ));
    }

    // Walls: one each side of the floor's edge, `height` above the floor's
    // top, `thickness` thick.
    let mut sides = Vec::new();
    for w in ["wall_left", "wall_right"] {
        let c = coords(&scene, &format!("visual:{id}#{w}"), &s);
        let c: Vec<(usize, f64, f64)> = c
            .into_iter()
            .map(|(i, b, n)| (i, b, n * wall_scale))
            .collect();
        let (lo, hi) = range(c.iter().map(|x| x.1));
        let (zlo, zhi) = range(c.iter().map(|x| x.2));
        let side = if hi <= TOL_MM {
            -1.0
        } else if lo >= -TOL_MM {
            1.0
        } else {
            bad.push(format!(
                "{tag} `{id}#{w}`: straddles the centre line ({lo:.3}..{hi:.3} mm)"
            ));
            continue;
        };
        sides.push(side);
        let (alo, ahi) = if side > 0.0 { (lo, hi) } else { (-hi, -lo) };
        if alo < half - thk - TOL_MM || ahi > half + thk + TOL_MM {
            bad.push(format!(
                "{tag} `{id}#{w}`: at {alo:.3}..{ahi:.3} mm from the centre line, want at the floor edge {half} ± thickness {thk}"
            ));
        }
        if ((ahi - alo) - thk).abs() > TOL_MM {
            bad.push(format!(
                "{tag} `{id}#{w}`: {:.3} mm thick, want {thk}",
                ahi - alo
            ));
        }
        if ((zhi - top) - h).abs() > TOL_MM {
            bad.push(format!(
                "{tag} `{id}#{w}`: top {:.3} mm above the floor, want {h}",
                zhi - top
            ));
        }
        if zlo < -thk - TOL_MM {
            bad.push(format!(
                "{tag} `{id}#{w}`: reaches {zlo:.3} mm below the rail plane"
            ));
        }
    }
    if sides.len() == 2 && sides[0] == sides[1] {
        bad.push(format!("{tag} `{id}`: both walls on the same side"));
    }

    // Flap: at the spline start.
    let flap = node_vertices(&scene, &format!("visual:{id}#flap"));
    let c0 = s[0].centre;
    let c1 = s[last].centre;
    let mid = scale(
        flap.iter().fold([0.0; 3], |a, v| add(a, *v)),
        1.0 / flap.len().max(1) as f64,
    );
    let near = flap
        .iter()
        .map(|v| dist(*v, c0))
        .fold(f64::INFINITY, min_f64);
    if dist(mid, c0) >= dist(mid, c1)
        || near > max_f64(st.width, f64::from(def.gauge.unwrap_or(0.0)))
    {
        bad.push(format!(
            "{tag} `{id}#flap`: centroid {mid:?} is not at the start {c0:?} (nearest vertex {near:.3} mm)"
        ));
    }
    bad
}

/// REQ-VIS-001 (brief requirement 2): the fixture's two plastic ramps
/// (`ramp_b`: width 50 > gauge 30, height 20, thickness 2, `acrylic_clear`;
/// `ramp_c`: width 20 < gauge 30, default height 25 and thickness 3,
/// default `plastic_translucent`).
#[test]
fn req_vis_001_plastic_ramp_floor_walls_and_flap_follow_the_rails() {
    let g = generated();
    let l = layout();
    let mut bad = Vec::new();
    for id in ["wire_b", "wire_c"] {
        bad.extend(ramp_problems(
            "fixture", &l, &g.table, &g.glb, id, [0.0; 3], 1.0,
        ));
    }
    assert!(bad.is_empty(), "plastic ramps:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 2 "several values"): `ramp_b`'s
/// overrides swept (the default style, narrow and low, wide and tall,
/// thin and thick).
#[test]
fn req_vis_001_plastic_ramp_overrides_sweep() {
    let l = layout();
    let mut bad = Vec::new();
    let cases: [Option<(f32, f32, f32)>; 5] = [
        None,
        Some((40.0, 10.0, 1.0)),
        Some((80.0, 35.0, 5.0)),
        Some((24.0, 50.0, 0.5)),
        Some((30.0, 15.0, 8.0)),
    ];
    for (k, case) in cases.into_iter().enumerate() {
        let mut t = base_table();
        let p = t.parts.iter_mut().find(|p| p.id == "ramp_b").unwrap();
        p.overrides = case.map(|(w, h, th)| StyleFields {
            width: Some(w),
            height: Some(h),
            thickness: Some(th),
            ..StyleFields::default()
        });
        let g = match pin_tablegen::layout::generate(&l, &t) {
            Ok(g) => g,
            Err(e) => {
                bad.push(format!("case {k} {case:?}: generate: {e}"));
                continue;
            }
        };
        bad.extend(ramp_problems(
            &format!("case {k} {case:?}"),
            &l,
            &g.table,
            &g.glb,
            "wire_b",
            [0.0; 3],
            1.0,
        ));
    }
    assert!(bad.is_empty(), "plastic ramp sweep:\n{}", bad.join("\n"));
}

/// The oracle can fail (brief "TESTS REQUIRED"): the fixture's `ramp_b`
/// floor shifted 1 mm along z, or its walls 10 % taller in the frame,
/// fail the floor-top and wall-height checks.
#[test]
fn req_vis_001_plastic_ramp_oracle_rejects_a_moved_floor_and_tall_walls() {
    let g = generated();
    let l = layout();
    let clean = ramp_problems("clean", &l, &g.table, &g.glb, "wire_b", [0.0; 3], 1.0);
    // The negative cases are only meaningful once the ramp passes.
    if !clean.is_empty() {
        panic!("the clean ramp must pass first:\n{}", clean.join("\n"));
    }
    let moved = ramp_problems(
        "moved",
        &l,
        &g.table,
        &g.glb,
        "wire_b",
        [0.0, 0.0, 1.0],
        1.0,
    );
    assert!(
        moved.iter().any(|p| p.contains("#floor`: top")),
        "a floor 1 mm up must fail: {moved:?}"
    );
    let tall = ramp_problems("tall", &l, &g.table, &g.glb, "wire_b", [0.0; 3], 1.1);
    assert!(
        tall.iter().any(|p| p.contains("above the floor")),
        "walls 10 % taller must fail: {tall:?}"
    );
}

/// REQ-VIS-001 (contract 1): a wireform not bound to a plastic ramp gets no
/// ramp detail nodes.
#[test]
fn req_vis_001_plain_wireforms_have_no_ramp_details() {
    let g = generated();
    let scene = scene_of(&g.glb, "plain");
    for id in ["wire_a", "wire_d"] {
        for d in ["floor", "wall_left", "wall_right", "flap"] {
            let n = format!("visual:{id}#{d}");
            assert!(!has(&scene, &n), "`{n}` must not exist");
        }
    }
}
