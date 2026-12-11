//! #109 (KP-028) Independent Tester spec tests, deliverable 1: a CPU
//! orthographic top-down render of the generated bundle (REQ-VIS-003,
//! acceptance "A top-down render: the art under each insert lies within 1 mm
//! of the insert; the title band's region mean matches the image within
//! 5 %"). Analytic assertions only (D30a); the renders are saved under
//! `$CARGO_TARGET_DIR/kp028/` for the verifier (D30c).

mod spec_kp028_support;

use pin_assetgen::art::{ColorType, playfield_from_layout, playfield_px_per_mm, title_band_mm};
use pin_core::schema::{LayoutManifest, TableManifest};
use spec_kp028_support::*;

/// Builds, loads and renders one bundle; checks the loaded image is the
/// library image; returns everything the checks need.
fn build_and_render(
    name: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
) -> (Render, pin_assets::GltfScene, pin_assetgen::art::Image) {
    let meta = meta_of(table);
    let dir = tmp(name);
    let (_, kit) = build_bundle(layout, table, &meta, &dir);
    assert!(
        kit.get("img_playfield").is_some(),
        "{name}: no img_playfield"
    );
    let scene = load_scene(&dir);
    let image = playfield_from_layout(&meta, layout, table);
    assert_eq!(image.color, ColorType::Rgb, "{name}");
    // The image id resolves: the `playfield_art` texture is the library
    // image (the floor keeps `wood` until #114 KP-033 re-points it at the
    // art; its UVs map this image; #109 CI fix).
    let floor = scene
        .meshes
        .iter()
        .find(|m| m.name == "floor")
        .expect("floor node");
    assert!(!floor.uvs.is_empty(), "{name}: floor has no UVs");
    let mat = scene
        .materials
        .iter()
        .find(|m| m.name == "playfield_art")
        .expect("playfield_art material");
    let img = &scene.images[mat.base_color_image.expect("art base colour texture")];
    assert_eq!(
        (img.width, img.height),
        (image.width, image.height),
        "{name}"
    );
    let rgb: Vec<u8> = img
        .rgba8
        .chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    assert!(
        rgb == image.data,
        "{name}: the bundle's image is not playfield_from_layout's"
    );
    let render = render_topdown(
        &scene,
        f64::from(layout.playfield.width),
        f64::from(layout.playfield.length),
    );
    let path = render.save(name);
    eprintln!("{name}: render saved to {}", path.display());
    let _ = std::fs::remove_dir_all(dir);
    (render, scene, image)
}

/// Fixture inserts and lanes must not sit inside the title band (a fixture
/// precondition, not a product requirement).
fn assert_fixture_clear_of_band(layout: &LayoutManifest) {
    let b = title_band_mm(layout);
    for ins in &layout.inserts {
        let h = ins.size / 2.0 + 8.0;
        let (x, y) = (ins.position[0], ins.position[1]);
        let disjoint = x + h < b[0] || x - h > b[2] || y + h < b[1] || y - h - 25.0 > b[3];
        assert!(
            disjoint,
            "fixture insert {ins:?} overlaps the title band {b:?}"
        );
    }
}

/// REQ-VIS-003 / F.3 (brief 1a, 1b, 1c, 1d): for every fixture variant (all
/// four shapes at asymmetric positions and several sizes, lamp colours not in
/// the palette), the exact-lamp-colour art around each insert is centred
/// within 1 mm of the insert mesh's bounding-box centre; the title band
/// matches the image within 5 % and is not flat; lane outlines and arrows
/// are where the layout puts them.
#[test]
fn req_vis_003_fixture_topdown_inserts_title_and_lanes_line_up() {
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    let meta = meta_of(&table);
    for (v, inserts) in insert_variants().iter().enumerate() {
        let layout = fixture_layout(inserts);
        assert_fixture_clear_of_band(&layout);
        let name = format!("fixture_v{v}");
        let (render, scene, image) = build_and_render(&name, &layout, &table);
        let (m, skipped) = measure_inserts(&render, &scene, &layout, &table, &FIX_PALETTE);
        assert_eq!(skipped, 0, "fixture lamp colours are not palette colours");
        assert_eq!(m.len(), 4);
        for x in &m {
            eprintln!(
                "{name}: inserts[{}] {} art centre {:?} mesh centre {:?} distance {:.3} mm ({} samples)",
                x.index, x.lamp, x.art_centre_mm, x.mesh_centre_mm, x.distance_mm, x.matched
            );
        }
        assert_inserts_aligned(&name, &m);
        let s = f64::from(playfield_px_per_mm(&layout));
        check_title_band(&name, &render, &image, &layout, s);
        check_lanes(&name, &render, &layout, &meta);
    }
}

/// REQ-VIS-003 (brief 1b): orientation. A render whose rows are mirrored
/// (a v flip) or whose columns are mirrored would put each fixture insert's
/// lamp colour elsewhere: the mirrored positions hold no exact lamp-colour
/// art, so the 1 mm check above can only pass with the correct orientation.
#[test]
fn req_vis_003_fixture_mirrored_positions_hold_no_lamp_art() {
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    let inserts = &insert_variants()[0];
    let layout = fixture_layout(inserts);
    let (render, _, _) = build_and_render("fixture_orientation", &layout, &table);
    let (w, l) = (
        f64::from(layout.playfield.width),
        f64::from(layout.playfield.length),
    );
    for ins in &layout.inserts {
        let colour = lamp_colour(&table, &ins.lamp);
        let (x, y) = (f64::from(ins.position[0]), f64::from(ins.position[1]));
        let h = f64::from(ins.size) / 2.0 + 8.0;
        let count = |cx: f64, cy: f64| {
            render
                .samples_in([cx - h, cy - h, cx + h, cy + h])
                .iter()
                .filter(|&&(i, j)| render.nearest[render.at(i, j)] == colour)
                .count()
        };
        assert!(count(x, y) > 0, "{ins:?}: no lamp-colour art at the insert");
        for (mx, my, what) in [
            (w - x, y, "x mirror"),
            (x, l - y, "y mirror"),
            (w - x, l - y, "both"),
        ] {
            assert_eq!(
                count(mx, my),
                0,
                "{ins:?}: lamp-colour art at the {what} position"
            );
        }
    }
}

/// REQ-VIS-003 / REQ-CAB-002 (brief 1e): insert alignment and the title band
/// on every shipped table (`layout.toml` + `table.toml`, lamp colours as
/// declared; inserts whose lamp colour is also a palette colour are skipped
/// and counted).
#[test]
fn req_vis_003_shipped_tables_topdown_inserts_and_title_line_up() {
    let mut total_skipped = 0;
    let mut total_checked = 0;
    for name in SHIPPED {
        let (layout, table, _) = shipped(name);
        let palette = table.effective_theme().palette;
        let (render, scene, image) = build_and_render(name, &layout, &table);
        let (m, skipped) = measure_inserts(&render, &scene, &layout, &table, &palette);
        for x in &m {
            eprintln!(
                "{name}: inserts[{}] {} art centre {:?} mesh centre {:?} distance {:.3} mm ({} samples)",
                x.index, x.lamp, x.art_centre_mm, x.mesh_centre_mm, x.distance_mm, x.matched
            );
        }
        eprintln!(
            "{name}: {} inserts checked, {skipped} skipped (lamp colour is a palette colour)",
            m.len()
        );
        total_skipped += skipped;
        total_checked += m.len();
        assert_inserts_aligned(name, &m);
        let s = f64::from(playfield_px_per_mm(&layout));
        check_title_band(name, &render, &image, &layout, s);
    }
    eprintln!("shipped tables: {total_checked} inserts checked, {total_skipped} skipped");
    assert!(total_checked > 0, "no shipped insert was checked");
}
