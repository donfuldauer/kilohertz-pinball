//! The real validated bundle is the shared native/browser card source.
mod support;
use pin_app::orchestrator::{TableVisuals, validate_table};
use std::fs;
use support::{build_greybox_bundle, on_big_stack, scratch};

#[test]
fn apron_cards_use_snapshot_and_independent_overrides() {
    on_big_stack(|| {
        let dir = scratch("apron_cards");
        build_greybox_bundle(&dir);
        let read = || TableVisuals::of(&validate_table(&dir).unwrap());
        let first = read();
        let [Some(left), Some(right)] = first.apron_cards() else {
            panic!("two printed cards")
        };
        assert_ne!(left.rgba8, right.rgba8);
        for (slot, id) in ["img_apron_score", "img_apron_instructions"]
            .into_iter()
            .enumerate()
        {
            let mesh = first.meshes.iter().find(|m| m.name == id).unwrap();
            assert_eq!(mesh.uvs, [[0., 1.], [1., 1.], [1., 0.], [0., 0.]]);
            let p = &mesh.positions;
            assert!(p[0][0] < p[1][0] && p[0][1] < p[3][1]);
            assert_eq!(p[0][0] < 0.257, slot == 0);
            assert!(
                p.iter()
                    .all(|v| v[0] > 0. && v[0] < 0.465 && v[1] < 0.103 && v[2] > 0.04),
                "{p:?}"
            );
            assert!(mesh.normals.iter().all(|n| n[2] > 0.99));
        }
        // The right drain runs behind the instructions. Below the tray,
        // leave room for a 27 mm ball, without poking through the stock.
        let return_rail = |v: &TableVisuals| {
            v.meshes
                .iter()
                .find(|m| m.name == "visual:walls[6]")
                .unwrap()
                .clone()
        };
        let guide = return_rail(&first);
        assert!(
            guide
                .positions
                .iter()
                .any(|p| p[1] < 0.105 && p[2] >= 0.027)
        );
        assert!(
            guide
                .positions
                .iter()
                .all(|p| p[1] >= 0.105 || p[2] < 0.030)
        );
        assert!(
            guide
                .positions
                .iter()
                .any(|p| p[1] >= 0.105 && p[2] == 0.090)
        );
        let cabinet = dir.join("cabinet.toml");
        let base = fs::read_to_string(&cabinet).unwrap();
        // An explicitly assigned non-image fails locally. The other slot
        // remains usable, including a valid custom image at a different path.
        fs::write(&cabinet,format!("{base}\n[art]\nimg_apron_score='art/apron/instructions.png'\nimg_apron_instructions='table.toml'\n")).unwrap();
        let changed = read();
        let [Some(replaced), None] = changed.apron_cards() else {
            panic!("{:?}", changed.warnings)
        };
        assert_eq!(replaced.rgba8, right.rgba8);
        // No tray on this side: the whole rail must remain visible.
        let original = return_rail(&changed);
        assert!(
            original
                .positions
                .iter()
                .any(|p| p[1] == 0. && p[2] == 0.090)
        );
        assert_eq!(guide.positions[..2], original.positions[..2]);
        assert!(changed.warnings.iter().any(|w| w.contains("table.toml")));
        fs::remove_dir_all(dir).unwrap();
    });
}
