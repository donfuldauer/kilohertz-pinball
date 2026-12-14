//! #108 KP-027 Independent Tester property tests (GPU-free), brief items 7
//! and 8 (R11: untrusted tables stay untrusted; SPEC Subphase 5.5 backbox,
//! REQ-VIS-002 slot maths):
//!
//! * A Feature Lab bundle whose `backbox.glb` is replaced by bounded
//!   random bytes (256 cases), by a truncated or byte-flipped copy of the
//!   real scene (64 cases), or is missing, never panics the loader:
//!   `validate_table`, then (when it validates) `TableVisuals::of` (and,
//!   for the damaged and missing cases, `load_checked`). The GPU side (`TableRenderer::new` and a backglass
//!   frame) is `spec_kp027_balls_gpu::garbage_backbox_scene_does_not_panic_the_renderer`;
//!   random slot values through the renderer are
//!   `spec_kp027_slots_gpu::req_vis_002_random_slots_never_break_the_renderer`.
//! * The independent slot maths the bot-game harness poses the drawn parts
//!   with (SPEC Appendix A.5) is rigid for every kind and any finite slot,
//!   and the identity slot is the rest pose: the harness's oracle is sound.

mod spec_kp027_support;

use pin_app::orchestrator::{TableVisuals, load_checked, validate_table};
use pin_core::schema::table::MechKind;
use pin_core::snapshot::{IDENTITY_QUAT, MeshTransform};
use pin_sim::SimConfig;
use proptest::prelude::*;
use spec_kp027_support::geom::*;
use spec_kp027_support::scene::{pose_point, pose_rule};
use spec_kp027_support::{Shipped, bundle_copy, on_big_stack};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// One scratch copy of the Feature Lab bundle per test binary; cases
/// rewrite its `backbox.glb` one at a time.
fn scratch_bundle() -> &'static Mutex<PathBuf> {
    static B: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(bundle_copy(Shipped::FeatureLab, "props_backbox")))
}

fn real_backbox() -> &'static [u8] {
    static B: OnceLock<Vec<u8>> = OnceLock::new();
    B.get_or_init(|| std::fs::read(Shipped::FeatureLab.bundle().join("backbox.glb")).unwrap())
}

/// Loads `dir` as the app's render side does (`validate_table`, then
/// `TableVisuals::of`, which reads the backbox scene); with `sim`, also
/// `load_checked`. Panics only if something inside panics.
fn load(dir: &Path, sim: bool) -> Result<(), String> {
    let d = dir.to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&d)?;
        let v = TableVisuals::of(&checked);
        assert!(v.pitch_deg.is_finite());
        if sim {
            let _ = load_checked(&checked, SimConfig::default())?;
        }
        Ok(())
    })
}

fn with_backbox(bytes: Option<&[u8]>) -> Result<(), String> {
    with_backbox_sim(bytes, false)
}

fn with_backbox_sim(bytes: Option<&[u8]>, sim: bool) -> Result<(), String> {
    let dir = scratch_bundle().lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join("backbox.glb");
    match bytes {
        Some(b) => std::fs::write(&path, b).unwrap(),
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
    load(&dir, sim)
}

/// Item 7: a missing `backbox.glb` does not panic the loader, and the real
/// one loads.
#[test]
fn missing_backbox_scene_does_not_panic_the_loader() {
    let r = with_backbox_sim(None, true);
    println!("[kp027] missing backbox.glb: {r:?}");
    assert_eq!(with_backbox_sim(Some(real_backbox()), true), Ok(()));
}

fn random_case(mut bytes: Vec<u8>, magic: bool) {
    if magic && bytes.len() >= 12 {
        bytes[..4].copy_from_slice(b"glTF");
        bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
        let n = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&n.to_le_bytes());
    }
    let r = with_backbox(Some(&bytes));
    if std::env::var_os("KP027_VERBOSE").is_some() {
        println!(
            "[kp027] random backbox.glb ({} bytes): {:?}",
            bytes.len(),
            r.as_ref()
                .map_err(|e| e.lines().last().unwrap_or("").to_string())
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Items 7 and 8 (R11): 128 bounded random-bytes `backbox.glb` files
    /// (up to 4 KiB) never panic the loader (with the next test: 256
    /// random-bytes cases, split in two to keep each test short).
    #[test]
    fn random_backbox_bytes_never_panic_the_loader(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        random_case(bytes, false);
    }

    /// Items 7 and 8 (R11): 128 more random `backbox.glb` files that start
    /// with a valid glTF binary header (magic, version 2, length), so the
    /// parser reads past the header.
    #[test]
    fn random_backbox_after_a_gltf_header_never_panics_the_loader(
        bytes in proptest::collection::vec(any::<u8>(), 12..4096),
    ) {
        random_case(bytes, true);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Items 7 and 8 (R11): the real backbox scene truncated at a random
    /// length or with up to 32 random bytes overwritten never panics the
    /// loader.
    #[test]
    fn damaged_backbox_scene_never_panics_the_loader(
        cut in 0usize..=100,
        flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 0..32),
    ) {
        let good = real_backbox();
        let mut b = good[..good.len() * cut / 100].to_vec();
        if !b.is_empty() {
            for (i, x) in flips {
                let k = i % b.len();
                b[k] = x;
            }
        }
        let r = with_backbox_sim(Some(&b), true);
        if std::env::var_os("KP027_VERBOSE").is_some() {
            println!("[kp027] damaged backbox.glb ({} bytes): {:?}", b.len(), r.as_ref().map_err(|e| e.lines().last().unwrap_or("").to_string()));
        }
    }
}

const KINDS: [MechKind; 11] = [
    MechKind::Bumper,
    MechKind::Sling,
    MechKind::DropTarget,
    MechKind::Spinner,
    MechKind::Vuk,
    MechKind::Plunger,
    MechKind::Kickback,
    MechKind::Diverter,
    MechKind::NewtonBall,
    MechKind::Gate,
    MechKind::StandupTarget,
];

fn finite3() -> impl Strategy<Value = [f32; 3]> {
    [-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// The harness oracle (SPEC A.5 maths): for every kind and any finite
    /// slot (any non-zero quaternion), posing keeps distances between part
    /// points (rigid), and the rest slot poses a part at rest.
    #[test]
    fn slot_maths_is_rigid_and_rest_is_identity(
        k in 0usize..KINDS.len(),
        t in finite3(),
        t0 in finite3(),
        q in [-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0],
        a in finite3(),
        b in finite3(),
    ) {
        prop_assume!(q.iter().map(|x| x * x).sum::<f32>() > 1e-3);
        let rule = pose_rule(KINDS[k]);
        let slot = MeshTransform { position_m: t, orientation: q };
        let rest = MeshTransform { position_m: t0, orientation: IDENTITY_QUAT };
        let (a, b) = (v(a), v(b));
        let pa = pose_point(rule, &slot, &rest, a);
        let pb = pose_point(rule, &slot, &rest, b);
        prop_assert!(pa.iter().chain(&pb).all(|x| x.is_finite()));
        prop_assert!((dist(pa, pb) - dist(a, b)).abs() < 1e-5);
        let still = pose_point(rule, &rest, &rest, a);
        let offset_rest = MeshTransform::default();
        let still_offset = pose_point(rule, &offset_rest, &rest, a);
        // The published rest slot of an offset kind is the zero offset; of
        // a pivot kind its pivot with the identity orientation.
        prop_assert!(dist(still, a) < 1e-9 || dist(still_offset, a) < 1e-9);
    }
}
