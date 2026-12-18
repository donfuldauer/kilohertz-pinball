//! KP-010 (#90) acceptance I: the Appendix A.5 example is a committed fixture that
//! parses and resolves (REQ-BUILD-005).

mod kp010_common;

use kp010_common::{PARTS_TABLE, layout};
use pin_core::schema::parts::Shape;
use pin_core::{PhysicsDefaults, TableManifest};

/// REQ-BUILD-005: the example fixture parses, and resolves with the A.3 layout and the
/// physics defaults.
#[test]
fn req_build_005_a5_fixture_parses_and_resolves() {
    let t = TableManifest::from_toml_str(PARTS_TABLE).unwrap();
    let l = layout();
    let parts = t.all_parts(&l).unwrap();
    assert_eq!(
        parts.len(),
        t.parts.len() - 1 + 6,
        "one layout-bound part, six layout elements"
    );
    t.check_physical_pairs(&l, &PhysicsDefaults::builtin())
        .unwrap();
    let logo = parts.iter().find(|p| p.name == "apron_logo").unwrap();
    assert_eq!(logo.fields.shape, Some(Shape::Polygon));
    assert_eq!(logo.physical(), None);
}
