//! REQ-VIS-002 / REQ-VIS-006 (SPEC §7.4, issue #281, KP-130), Independent
//! Tester, black box. O2: `mech_visual` draws a diverter's blade at rest
//! where the simulation has it: equal to the union of the `<id>.off`
//! colliders (enabled at rest); with only `<id>.on` or bare `<id>`
//! colliders (disabled at rest) a flush plate, nothing in the ball's path;
//! `.on` + `.off` -> the `.off` set only; none -> a flush plate of the
//! mech's `length`. A gate draws the union of `<id>` and `<id>.on` and
//! ignores `<id>.off`.

#[path = "spec_kp130_common.rs"]
mod kp;

use kp::*;
use pin_core::schema::PhysicsDefaults;
use pin_core::schema::table::{MechDef, MechKind};
use pin_tablegen::parts::{
    BoundCollider, FLUSH_MM, MECH_FOOTPRINT_TOLERANCE_MM, MechNode, mech_visual,
};

const ID: &str = "walls[3]";

fn run(def: &MechDef, rs: &[&Ribbon]) -> Vec<MechNode> {
    let bound: Vec<BoundCollider> = rs
        .iter()
        .map(|r| BoundCollider {
            name: &r.name,
            positions: &r.positions,
            normals: &r.normals,
            indices: &r.indices,
        })
        .collect();
    mech_visual(def, &PhysicsDefaults::builtin().mechs, &[], &bound)
        .unwrap_or_else(|e| panic!("mech_visual: {e}"))
}

fn part_nodes<'a>(nodes: &'a [MechNode], part: &str) -> Vec<&'a MechNode> {
    nodes
        .iter()
        .filter(|n| n.name.ends_with(&format!(".{part}")) || n.name == part)
        .collect()
}

fn mm(n: &MechNode) -> Vec<V3> {
    n.mesh
        .positions
        .iter()
        .map(|p| f64v(*p).map(|v| v * 1000.0))
        .collect()
}

fn bounds(nodes: &[&MechNode]) -> Aabb {
    Aabb::of(&nodes.iter().flat_map(|n| mm(n)).collect::<Vec<_>>())
}

/// The ribbon set of a case: three distinguishable walls (35 mm tall, 3 mm
/// thick), at x offset `dx` and angle given by `a`.
fn ribbon(name: &str, k: usize, dx: f64, a: f64) -> Ribbon {
    let c = [120.0 + dx + 60.0 * k as f64, 300.0 + 25.0 * k as f64];
    let (s, co) = (libm::sin(a.to_radians()), libm::cos(a.to_radians()));
    let half = 20.0 + 5.0 * k as f64;
    Ribbon::new(
        name,
        [c[0] - half * co, c[1] - half * s],
        [c[0] + half * co, c[1] + half * s],
        3.0,
        35.0,
    )
}

fn def(kind: MechKind, a: f64) -> MechDef {
    let mut d = mech(ID, kind, [150.0, 320.0, 0.0]);
    d.angle_deg = Some(a as f32);
    d
}

const ANG: [f64; 4] = [0.0, 30.0, 90.0, 147.0];

fn assert_blade_exists_moving(nodes: &[MechNode], what: &str) {
    let b = part_nodes(nodes, "blade");
    assert!(
        !b.is_empty(),
        "{what}: no blade node in {:?}",
        nodes.iter().map(|n| &n.name).collect::<Vec<_>>()
    );
    assert!(b.iter().all(|n| n.moving), "{what}: blade not moving");
}

/// No vertex of any node of the mech higher than FLUSH_MM above `z` inside
/// the plan footprint of any of `rs`.
fn assert_nothing_in_the_way(nodes: &[MechNode], rs: &[&Ribbon], z: f64, what: &str) {
    for n in nodes {
        for v in mm(n) {
            if v[2] > z + f64::from(FLUSH_MM) + 1e-6 {
                for r in rs {
                    assert!(
                        !r.contains_plan(v[0], v[1]),
                        "{what}: node `{}` vertex {v:?} stands in the footprint of `{}`",
                        n.name,
                        r.name
                    );
                }
            }
        }
    }
}

/// REQ-VIS-002: `.off` colliders only: the blade equals their union.
#[test]
fn req_vis_002_diverter_blade_equals_the_off_colliders() {
    for a in ANG {
        for count in [1usize, 2, 3] {
            let off: Vec<Ribbon> = (0..count)
                .map(|k| ribbon(&format!("{ID}.off"), k, 0.0, a + 20.0 * k as f64))
                .collect();
            let refs: Vec<&Ribbon> = off.iter().collect();
            let nodes = run(&def(MechKind::Diverter, a), &refs);
            assert_blade_exists_moving(&nodes, "off only");
            let blade = part_nodes(&nodes, "blade");
            let e = bounds(&blade).face_error(&union_bounds(&refs));
            assert!(
                e <= f64::from(MECH_FOOTPRINT_TOLERANCE_MM),
                "angle {a}, {count} `.off`: blade vs union {e} mm"
            );
        }
    }
}

/// REQ-VIS-006: `.on` only, bare `<id>` only, and `.on` + bare: the blade
/// exists and is moving but nothing of the mech stands in the ball's path.
#[test]
fn req_vis_006_diverter_with_only_on_or_bare_colliders_draws_nothing_in_the_path() {
    for a in ANG {
        for names in [
            vec![format!("{ID}.on")],
            vec![ID.to_string()],
            vec![format!("{ID}.on"), ID.to_string()],
            vec![format!("{ID}.on"), format!("{ID}.on")],
        ] {
            let rs: Vec<Ribbon> = names
                .iter()
                .enumerate()
                .map(|(k, n)| ribbon(n, k, 0.0, a + 15.0 * k as f64))
                .collect();
            let refs: Vec<&Ribbon> = rs.iter().collect();
            let nodes = run(&def(MechKind::Diverter, a), &refs);
            let what = format!("angle {a}, colliders {names:?}");
            assert_blade_exists_moving(&nodes, &what);
            assert_nothing_in_the_way(&nodes, &refs, 0.0, &what);
        }
    }
}

/// REQ-VIS-002: `.on` and `.off` together: the blade equals the `.off` set
/// only, not the union with `.on`.
#[test]
fn req_vis_002_diverter_with_on_and_off_draws_the_off_set_only() {
    for a in ANG {
        let on = ribbon(&format!("{ID}.on"), 0, -60.0, a);
        let off = ribbon(&format!("{ID}.off"), 1, 40.0, a + 40.0);
        let nodes = run(&def(MechKind::Diverter, a), &[&on, &off]);
        assert_blade_exists_moving(&nodes, "on+off");
        let blade = bounds(&part_nodes(&nodes, "blade"));
        let e = blade.face_error(&union_bounds(&[&off]));
        assert!(
            e <= f64::from(MECH_FOOTPRINT_TOLERANCE_MM),
            "angle {a}: vs off {e} mm"
        );
        let both = union_bounds(&[&on, &off]);
        assert!(
            blade.face_error(&both) > 1.0,
            "angle {a}: blade matches the union with `.on`"
        );
        // Order of the bound colliders does not matter.
        let nodes2 = run(&def(MechKind::Diverter, a), &[&off, &on]);
        let e2 = bounds(&part_nodes(&nodes2, "blade")).face_error(&blade);
        assert!(e2 <= 1e-3, "angle {a}: order changes the blade by {e2} mm");
    }
}

/// REQ-VIS-002: no bound collider: a flush plate whose width follows the
/// mech's `length` (default 40 mm), moving.
#[test]
fn req_vis_002_diverter_without_colliders_is_a_flush_plate_of_length() {
    for a in [0.0, 90.0] {
        let extent = |length: Option<f32>| {
            let mut d = def(MechKind::Diverter, a);
            d.length = length;
            let nodes = run(&d, &[]);
            assert_blade_exists_moving(&nodes, "none");
            let blade = part_nodes(&nodes, "blade");
            for n in &blade {
                for v in mm(n) {
                    assert!(
                        v[2] <= f64::from(FLUSH_MM) + 1e-6,
                        "angle {a}: vertex {v:?} not flush"
                    );
                }
            }
            let b = bounds(&blade);
            libm::fmax(b.hi[0] - b.lo[0], b.hi[1] - b.lo[1])
        };
        let d40 = extent(None);
        let e40 = extent(Some(40.0));
        let e60 = extent(Some(60.0));
        assert!(d40 >= 40.0 - 0.1, "angle {a}: default plate {d40} mm");
        assert!(
            (d40 - e40).abs() <= 1e-3,
            "default length is 40 mm: {d40} vs {e40}"
        );
        assert!(
            ((e60 - e40) - 20.0).abs() <= 0.2,
            "angle {a}: length 60 vs 40 grows by {} mm",
            e60 - e40
        );
    }
}

/// REQ-VIS-002: a gate draws the union of its `<id>` and `<id>.on`
/// colliders and ignores `<id>.off`.
#[test]
fn req_vis_002_gate_flap_is_the_union_of_bare_and_on_and_ignores_off() {
    for a in ANG {
        let bare = ribbon(ID, 0, -50.0, a);
        let on = ribbon(&format!("{ID}.on"), 1, 30.0, a + 25.0);
        let off = ribbon(&format!("{ID}.off"), 2, 90.0, a + 50.0);
        let d = def(MechKind::Gate, a);
        for (rs, want) in [
            (vec![&bare, &on], vec![&bare, &on]),
            (vec![&bare, &on, &off], vec![&bare, &on]),
            (vec![&on, &off, &bare], vec![&bare, &on]),
            (vec![&bare], vec![&bare]),
            (vec![&on], vec![&on]),
        ] {
            let nodes = run(&d, &rs);
            let flap = part_nodes(&nodes, "flap");
            assert!(
                !flap.is_empty() && flap.iter().all(|n| n.moving),
                "angle {a}: flap"
            );
            let e = bounds(&flap).face_error(&union_bounds(&want));
            assert!(
                e <= f64::from(MECH_FOOTPRINT_TOLERANCE_MM),
                "angle {a}, bound {:?}: flap vs union {e} mm",
                rs.iter().map(|r| r.name.clone()).collect::<Vec<_>>()
            );
        }
    }
}
