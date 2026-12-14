//! KP-131 (issue #282), Independent Tester, black box (optional test 9): a
//! generated bundle with a stand-up target between a bumper and a sling loads
//! in `Simulation`, publishes one dynamic-mesh slot per `[[mechs]]` entry
//! (SPEC Appendix A "Dynamic mesh slot convention", REQ-VIS-002) and the
//! stand-up's slot (index 1) is the identity transform on every tick, because
//! the target never moves.

use pin_core::snapshot::MeshTransform;
use pin_sim::{SimConfig, Simulation};
use pin_tablegen::layout::{generate, parse_layout, write_bundle};
use std::path::{Path, PathBuf};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn on_sim_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn bundle() -> Dir {
    let tg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_tablegen/tests");
    let layout =
        parse_layout(&std::fs::read_to_string(tg.join("fixtures/spec_kp131/layout.toml")).unwrap())
            .unwrap();
    let table = pin_core::schema::TableManifest::from_toml_str(
        &std::fs::read_to_string(tg.join("fixtures/spec_kp131/table.toml")).unwrap(),
    )
    .unwrap();
    let g = generate(&layout, &table).unwrap_or_else(|e| panic!("generate: {e}"));
    let dir = std::env::temp_dir().join(format!("pin_sim_kp131_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex"),
        &dir,
    );
    std::fs::write(dir.join("backbox.glb"), b"placeholder").unwrap();
    write_bundle(&g, &dir).unwrap();
    Dir(dir)
}

/// REQ-VIS-002: one slot per mech in `[[mechs]]` order, the stand-up's slot
/// is the identity on every tick.
#[test]
fn req_vis_002_standup_slot_is_identity_every_tick() {
    let b = bundle();
    let path = b.0.clone();
    on_sim_thread(move || {
        let mut sim = Simulation::load(&path, SimConfig::default()).expect("load bundle");
        assert_eq!(sim.mech_set().len(), 3);
        assert_eq!(sim.snapshot().dynamic_mesh_count, 3);
        let ident = MeshTransform::default();
        for _ in 0..300 {
            sim.advance(1);
            let snap = sim.snapshot();
            assert_eq!(
                usize::from(snap.dynamic_mesh_count),
                3,
                "tick {}",
                snap.tick
            );
            assert_eq!(snap.dynamic_meshes()[1], ident, "tick {}", snap.tick);
        }
    });
    drop(b);
}
