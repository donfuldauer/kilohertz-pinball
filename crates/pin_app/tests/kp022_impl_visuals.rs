//! #102 KP-022 Implementer tests (GPU-free): `TableVisuals::of` turns a
//! table's `[[lamps]]` into `LampSource`s (SPEC §7.4 REQ-VIS-004) for the
//! grey box with and without inserts, a patched grey box with explicit
//! positions and bad values, and Apex Circuit.

mod apex_support;
mod support;

use pin_app::orchestrator::{
    DEFAULT_FLASHER_COLOR, LAMP_INSERT_LIFT_M, LampSource, TableVisuals, lamp_parse_color,
    validate_table,
};
use pin_core::schema::table::LampKind;
use std::path::{Path, PathBuf};
use support::{greybox_bundle, greybox_inserts_bundle, on_big_stack, scratch};

fn visuals_of(dir: PathBuf) -> TableVisuals {
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        TableVisuals::of(&checked)
    })
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        let dst = to.join(p.file_name().unwrap());
        if p.is_dir() {
            copy_tree(&p, &dst);
        } else {
            std::fs::copy(&p, &dst).unwrap();
        }
    }
}

/// The table-frame centroid of every vertex of the meshes tagged `lamp`.
fn centroid(v: &TableVisuals, lamp: usize) -> [f32; 3] {
    let mut sum = [0.0f64; 3];
    let mut n = 0.0;
    for m in v.meshes.iter().filter(|m| m.lamp == Some(lamp)) {
        for p in &m.positions {
            let w = pin_render::pbr::math::transform_point(&m.model, *p);
            for k in 0..3 {
                sum[k] += f64::from(w[k]);
            }
            n += 1.0;
        }
    }
    assert!(n > 0.0, "no mesh tagged with lamp {lamp}");
    sum.map(|s| (s / n) as f32)
}

fn close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
}

/// REQ-VIS-004: the plain grey box has lamps but none with a position or a
/// tagged mesh: no lamp sources, no warnings, and its meshes are untouched
/// (none is lamp-tagged).
#[test]
fn req_vis_004_greybox_has_no_lamp_sources() {
    let v = visuals_of(greybox_bundle().to_path_buf());
    assert!(v.lamp_sources.is_empty(), "{:?}", v.lamp_sources);
    assert!(v.warnings.is_empty(), "{:?}", v.warnings);
    assert!(!v.meshes.is_empty());
    assert!(v.meshes.iter().all(|m| m.lamp.is_none()));
}

/// REQ-VIS-004: generated inserts make their lamps light sources at the
/// centroid of the insert meshes raised by `LAMP_INSERT_LIFT_M`, with the
/// lamp's colour (sRGB to linear) or the flasher default, LED response.
#[test]
fn req_vis_004_greybox_inserts_become_lamp_sources() {
    let v = visuals_of(greybox_inserts_bundle().to_path_buf());
    assert!(v.warnings.is_empty(), "{:?}", v.warnings);
    assert_eq!(v.lamp_sources.len(), 2, "{:?}", v.lamp_sources);
    assert!(v.lamp_sources[0].lamp < v.lamp_sources[1].lamp);
    let named = |n: &str| v.meshes.iter().find(|m| m.name == n).expect(n);
    let (bare, under) = (named("inserts[0]"), named("inserts[1]"));
    let by = |l: usize| -> &LampSource { v.lamp_sources.iter().find(|s| s.lamp == l).unwrap() };
    let powerball = by(bare.lamp.unwrap());
    let logo = by(under.lamp.unwrap());
    assert_eq!(powerball.kind, LampKind::Insert);
    assert_eq!(powerball.color, lamp_parse_color("#40c0ff").unwrap());
    assert!(!powerball.incandescent && powerball.radius_m.is_none());
    assert_eq!(logo.kind, LampKind::Flasher);
    assert_eq!(logo.color, DEFAULT_FLASHER_COLOR);
    for s in [powerball, logo] {
        let mut want = centroid(&v, s.lamp);
        want[2] += LAMP_INSERT_LIFT_M;
        assert!(
            close(s.position, want, 1e-5),
            "{:?} vs {want:?}",
            s.position
        );
    }
    // The inserts sit at (200, 300) and (380, 950) mm.
    assert!(close(
        powerball.position,
        [0.2, 0.3, powerball.position[2]],
        2e-3
    ));
    assert!(close(logo.position, [0.38, 0.95, logo.position[2]], 2e-3));
}

/// REQ-VIS-004 / R11: an explicit `position` (mm) wins and is converted to
/// metres; a malformed colour warns and falls back; a flasher's radius (mm)
/// becomes its reach; an unusable radius or position warns; the response
/// maps to `incandescent`.
#[test]
fn req_vis_004_patched_lamps_positions_colours_radius() {
    let dir = scratch("kp022_impl_patched");
    copy_tree(greybox_inserts_bundle(), &dir);
    let path = dir.join("table.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut out = String::new();
    let mut lamp = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            lamp = None;
        }
        // Drop the original optional keys of the two lamps we rewrite.
        if lamp.is_some()
            && ["color", "response", "position", "radius"]
                .iter()
                .any(|k| t.starts_with(k))
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if t == "id = \"powerball_lamp\"" {
            lamp = Some(0);
            out.push_str("position = [100.0, 200.0, 50.0]\ncolor = \"#zz0000\"\nresponse = \"incandescent\"\n");
        } else if t == "id = \"backglass_logo\"" {
            lamp = Some(1);
            out.push_str("radius = 120.0\ncolor = \"#FF0000\"\nposition = [1e30, 0.0, 0.0]\n");
        }
    }
    std::fs::write(&path, out).unwrap();
    let v = visuals_of(dir);
    assert_eq!(v.lamp_sources.len(), 2, "{:?}", v.lamp_sources);
    let warn = |what: &str| v.warnings.iter().filter(|w| w.contains(what)).count();
    assert_eq!(warn("lamp powerball_lamp: color"), 1, "{:?}", v.warnings);
    assert_eq!(warn("lamp backglass_logo: position"), 1, "{:?}", v.warnings);
    let p = v
        .lamp_sources
        .iter()
        .find(|s| s.kind == LampKind::Insert)
        .unwrap();
    assert!(
        close(p.position, [0.1, 0.2, 0.05], 1e-6),
        "{:?}",
        p.position
    );
    assert_eq!(p.color, [1.0; 3], "malformed colour falls back to white");
    assert!(p.incandescent);
    let f = v
        .lamp_sources
        .iter()
        .find(|s| s.kind == LampKind::Flasher)
        .unwrap();
    assert_eq!(f.color, [1.0, 0.0, 0.0]);
    assert!((f.radius_m.unwrap() - 0.12).abs() < 1e-7);
    // The absurd position fell back to the insert centroid.
    assert!(
        close(f.position, [0.38, 0.95, f.position[2]], 2e-3),
        "{:?}",
        f.position
    );
}

/// REQ-VIS-004: Apex Circuit's generated inserts become lamp sources in
/// lamp-index order, every one at a finite position over the playfield.
#[test]
fn req_vis_004_apex_lamp_sources() {
    let v = visuals_of(apex_support::apex_bundle().to_path_buf());
    assert!(v.warnings.is_empty(), "{:?}", v.warnings);
    assert!(!v.lamp_sources.is_empty());
    let lamps: Vec<usize> = v.lamp_sources.iter().map(|s| s.lamp).collect();
    assert!(lamps.windows(2).all(|w| w[0] < w[1]), "{lamps:?}");
    let (min, max) = v.bounds;
    for s in &v.lamp_sources {
        assert!(s.position.iter().all(|c| c.is_finite()));
        assert!(
            (min[0]..=max[0]).contains(&s.position[0])
                && (min[1]..=max[1]).contains(&s.position[1]),
            "{s:?} outside {min:?}..{max:?}"
        );
    }
}

/// The generated lenses carry their visual owner in the node name,
/// without requiring a second explicit lamp field in the glTF.
#[test]
fn req_vis_004_generated_bulbs_share_their_light() {
    let v = visuals_of(apex_support::apex_bundle().to_path_buf());
    for kind in [LampKind::Gi, LampKind::Flasher] {
        let mut seen = false;
        for source in v.lamp_sources.iter().filter(|s| s.kind == kind) {
            let bulb = v
                .meshes
                .iter()
                .find(|m| m.name.starts_with("visual:lamp:") && m.lamp == Some(source.lamp))
                .unwrap_or_else(|| panic!("no bulb for {source:?}"));
            assert_eq!(&bulb.material.base_color[..3], &source.color);
            assert!(bulb.material.lamp_emissive > 1.);
            seen = true;
        }
        assert!(seen, "missing {kind:?} bulbs");
    }
}
