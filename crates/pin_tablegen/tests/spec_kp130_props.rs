//! REQ-VIS-001 / REQ-VIS-002 (SPEC §7.4, issue #281, KP-130), Independent
//! Tester. O5: properties and robustness. Random wall counts, mech
//! placements and collider-name sets: generation is deterministic and
//! clean; the diverter-at-rest invariants hold for random ribbons; the
//! validator and loader survive random glb byte mutations (R11, bounded,
//! fixed seed).

#[path = "spec_kp130_common.rs"]
mod kp;

use kp::*;
use pin_core::schema::PhysicsDefaults;
use pin_core::schema::table::MechKind;
use pin_tablegen::parts::{
    BoundCollider, FLUSH_MM, MECH_FOOTPRINT_TOLERANCE_MM, mech_visual, validate_bundle,
    validate_visuals,
};
use proptest::prelude::*;

fn cfg() -> ProptestConfig {
    ProptestConfig {
        cases: 32,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x0128_1130),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn kind_of(b: bool) -> MechKind {
    if b {
        MechKind::Gate
    } else {
        MechKind::Diverter
    }
}

proptest! {
    #![proptest_config(cfg())]

    /// REQ-VIS-001: any wall count, any bound wall(s), either kind:
    /// identical glb bytes twice, one moving node per bound wall, no static
    /// drawing of it, and a clean validator report.
    #[test]
    fn req_vis_001_generation_is_deterministic_and_clean(
        n in 3usize..16,
        picks in proptest::collection::vec((any::<u8>(), any::<bool>()), 1..4),
    ) {
        let mut mechs = Vec::new();
        for (p, gate) in picks {
            let w = 1 + usize::from(p) % (n - 1);
            if mechs.iter().all(|m: &pin_core::schema::table::MechDef| m.id != format!("walls[{w}]")) {
                mechs.push(wall_mech(w, kind_of(gate)));
            }
        }
        let a = gen_n(n, mechs.clone());
        let b = gen_n(n, mechs.clone());
        prop_assert_eq!(&a.glb, &b.glb);
        let (_bun, t, s) = loaded(&a, "prop_gen");
        for m in &mechs {
            let part = if m.kind == MechKind::Gate { "flap" } else { "blade" };
            prop_assert_eq!(nodes(&s, &moving_node(&m.id, part)).len(), 1);
            let pre = format!("visual:{}", m.id);
            let leftover = s
                .meshes
                .iter()
                .any(|x| x.name.starts_with(&pre) && !x.name.starts_with("visual:mech:"));
            prop_assert!(!leftover);
        }
        let r = validate_visuals(&t, &s);
        let f = findings(&r);
        prop_assert!(f.is_empty(), "{}", dump(&f));
    }

    /// REQ-VIS-002 / REQ-VIS-006: the diverter-at-rest invariants for random
    /// ribbons and random subsets of `{id, id.on, id.off}`.
    #[test]
    fn req_vis_002_diverter_rest_invariants(
        mask in 0u8..8,
        ang in 0.0f64..180.0,
        cx in 80.0f64..400.0,
        cy in 100.0f64..900.0,
        half in 8.0f64..60.0,
        gap in 20.0f64..80.0,
        a_off in 0.0f64..90.0,
    ) {
        let id = "walls[2]";
        let names = [id.to_string(), format!("{id}.on"), format!("{id}.off")];
        let mut rs = Vec::new();
        for (k, nm) in names.iter().enumerate() {
            if mask & (1 << k) != 0 {
                let a = (ang + a_off * k as f64).to_radians();
                let c = [cx + gap * k as f64, cy + gap * 0.5 * k as f64];
                let (s, co) = (libm::sin(a), libm::cos(a));
                rs.push(Ribbon::new(nm, [c[0] - half * co, c[1] - half * s], [c[0] + half * co, c[1] + half * s], 3.0, 35.0));
            }
        }
        let mut d = mech(id, MechKind::Diverter, [cx as f32, cy as f32, 0.0]);
        d.angle_deg = Some(ang as f32);
        let bound: Vec<BoundCollider> = rs.iter().map(|r| BoundCollider {
            name: &r.name, positions: &r.positions, normals: &r.normals, indices: &r.indices,
        }).collect();
        let nodes = mech_visual(&d, &PhysicsDefaults::builtin().mechs, &[], &bound);
        prop_assert!(nodes.is_ok());
        let nodes = nodes.unwrap();
        let blade: Vec<_> = nodes.iter().filter(|n| n.name.ends_with(".blade")).collect();
        prop_assert!(!blade.is_empty() && blade.iter().all(|n| n.moving));
        let to_mm = |n: &pin_tablegen::parts::MechNode| -> Vec<V3> {
            n.mesh.positions.iter().map(|p| f64v(*p).map(|v| v * 1000.0)).collect()
        };
        let off: Vec<&Ribbon> = rs.iter().filter(|r| r.name.ends_with(".off")).collect();
        if !off.is_empty() {
            let bb = Aabb::of(&blade.iter().flat_map(|n| to_mm(n)).collect::<Vec<_>>());
            prop_assert!(bb.face_error(&union_bounds(&off)) <= f64::from(MECH_FOOTPRINT_TOLERANCE_MM));
        } else {
            for n in &nodes {
                for v in to_mm(n) {
                    if v[2] > f64::from(FLUSH_MM) + 1e-6 {
                        for r in &rs {
                            prop_assert!(!r.contains_plan(v[0], v[1]), "{} vertex {:?} in {}", n.name, v, r.name);
                        }
                    }
                }
            }
        }
    }
}

/// A fixed-seed xorshift for the byte mutations (R3: no entropy).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// R11 (REQ-VIS-001): 200 mutations of the glb of a table with a gate- and
/// a diverter-bound wall: the loader, `validate_visuals` and
/// `validate_bundle` return Ok or Err and never panic.
#[test]
fn req_vis_001_mutated_glb_never_panics() {
    let g = gen_n(
        8,
        vec![
            wall_mech(3, MechKind::Gate),
            wall_mech(5, MechKind::Diverter),
        ],
    );
    let b = Bundle::with(&g, "kp130_mut");
    let glb = g.glb.clone();
    let len = glb.len();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..200 {
        let mut bytes = glb.clone();
        let flips = 1 + rng.next() % 12;
        for _ in 0..flips {
            let head = rng.next().is_multiple_of(2);
            let at = (rng.next() as usize) % if head { 4096.min(len) } else { len };
            bytes[at] ^= (rng.next() as u8) | 1;
        }
        if (i as u32).is_multiple_of(25) {
            bytes.truncate((rng.next() as usize) % len);
        }
        std::fs::write(b.0.join("playfield.glb"), &bytes).unwrap();
        let _ = validate_bundle(&b.vfs());
        if let Ok(scene) = try_scene_of(&bytes, "kp130_mut_scene")
            && let Ok(table) = pin_assets::load_table(&b.vfs())
        {
            let _ = validate_visuals(&table, &scene);
        }
    }
}
