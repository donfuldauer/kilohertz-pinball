//! REQ-VIS-001/002/003, F.4a: compare the contact surface and footprint
//! with the stock kit. Check the image samples used by the actual UVs.
use super::*;
use pin_assets::gltf::GltfScene;
use pin_render::pbr::{MaterialKind, math::IDENTITY};
use pin_tablegen::parts::PartMesh;
use std::f32::consts::PI;

macro_rules! generated {
    ($id:literal) => {{
        let table = TableManifest::from_toml_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/",
            $id,
            "/table.toml"
        )))
        .unwrap();
        let layout = pin_tablegen::layout::parse_layout(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/",
            $id,
            "/layout.toml"
        )))
        .unwrap();
        let src = pin_tablegen::layout::generate(&layout, &table).unwrap();
        (
            table,
            crate::orchestrator::table::load_glb_bytes("playfield.glb", &src.glb).unwrap(),
        )
    }};
}

fn part(scene: &GltfScene, name: &str) -> (VisualMesh, PbrMaterial) {
    let m = scene.meshes.iter().find(|m| m.name == name).unwrap();
    let g = &scene.materials[m.material.unwrap()];
    let mut out = mesh(
        name,
        PartMesh {
            positions: m.positions.clone(),
            normals: m.normals.clone(),
            indices: m.indices.clone(),
            material: g.name.clone(),
        },
    );
    out.material.base_color = g.base_color;
    out.model = m.transform;
    (out, g.clone())
}

fn mesh(name: &str, src: PartMesh) -> VisualMesh {
    VisualMesh {
        name: name.into(),
        positions: src.positions,
        normals: src.normals,
        indices: src.indices,
        model: IDENTITY,
        material: MaterialKind::PlayfieldWood.params(),
        transparent: false,
        double_sided: true,
        lamp: None,
        uvs: Vec::new(),
        base_color_image: None,
        emissive_image: None,
    }
}

fn ink(image: &ImageData, [u, v]: [f32; 2]) -> Ink {
    let x = ((image.width as f32 * u) as u32).min(image.width - 1);
    let y = ((image.height as f32 * v) as u32).min(image.height - 1);
    let i = (4 * (x + y * image.width)) as usize;
    image.rgba8[i..i + 3].try_into().unwrap()
}

#[test]
fn req_vis_006_only_matching_unadorned_layout_rails_yield_to_the_kit() {
    use super::super::wires;
    for (table, scene) in [generated!("apex_circuit"), generated!("sky_deck")] {
        let kit = wires::replacement(&table, &scene).unwrap();
        let layout = scene.meshes.iter().find(|m| m.name == "ramps[0]").unwrap();
        let g = &scene.materials[layout.material.unwrap()];
        assert!(wires::duplicate(layout, g, kit), "{}", table.meta.id);
        for change in 0..12 {
            let mut tube = layout.clone();
            let mut paint = g.clone();
            match change {
                0 => tube.transform[3][1] += 0.001,
                1 => tube.positions[24][0] += 0.00001,
                2 => tube.indices.swap(0, 1),
                3 => tube.normals[3][0] += 0.01,
                4 => tube.uvs.resize(tube.positions.len(), [0., 0.]),
                5 => tube.extras.lamp = Some("lit".into()),
                6 => tube.extras.collision_layer = Some(7),
                7 => paint.base_color_image = Some(1),
                8 => paint.normal_image = Some(0),
                9 => paint.base_color[2] = 0.5,
                10 => paint.emissive[1] = 1.,
                _ => paint.roughness = 0.4,
            }
            assert!(!wires::duplicate(&tube, &paint, kit), "change {change}");
        }
    }
}

#[test]
fn req_vis_007_stock_cup_keeps_the_lip_and_bottom_at_their_original_depths() {
    let (table, scene) = generated!("sky_deck");
    let mut kit = Finishes::for_table(&table, None);
    let (cup, g) = part(&scene, "visual:mech:vuk#cup");
    let mut images = vec![];
    let mut m = cup.clone();
    assert!(kit.form(&mut m, &table, &g, &mut images));
    assert_eq!(cup.positions, m.positions);
    assert_eq!(cup.indices, m.indices);
    assert_eq!(cup.normals, m.normals);
    assert_eq!(m.uvs.len(), m.positions.len());
    let tex = &images[m.base_color_image.unwrap()];
    let base = m.positions.len() / 3 * 2;
    for wall in m.uvs[..base].chunks_exact(2) {
        let [r, g, b] = ink(tex, wall[1]);
        assert!(r > g && g > b && b > 48);
        assert!(ink(tex, wall[0]).iter().all(|&v| v < 20));
    }
    assert!(m.uvs[base..].iter().all(|uv| uv[0] > 0.20));
    assert!(ink(tex, m.uvs[base]).iter().all(|&v| v < 20));
    // Leave an independent replacement or modified finish alone.
    let mut m = cup.clone();
    m.positions[1][2] += 0.0005;
    assert!(!kit.form(&mut m, &table, &g, &mut images));
    let mut custom = g;
    custom.metallic = 0.8;
    assert!(!kit.form(&mut cup.clone(), &table, &custom, &mut images));
}

#[test]
fn req_vis_003_tinted_stock_guides_share_bare_crowns_and_painted_webs() {
    let (table, scene) = generated!("sky_deck");
    let mut kit = Finishes::for_table(&table, None);
    let mut images = vec![];
    for (k, height) in [(1, 0.100), (2, 0.100), (3, 0.035), (11, 0.035), (19, 0.035)] {
        let (mut m, src) = part(&scene, &format!("visual:walls[{k}]"));
        assert_eq!(src.name, "wood_painted#203973");
        let original = m.clone();
        let mut unstyled = Finishes::new(&[]);
        assert!(!unstyled.form(&mut m, &table, &src, &mut images));
        assert_eq!(m, original);
        for bad in 0..3 {
            let mut invalid = src.clone();
            let mut check = original.clone();
            match bad {
                0 => invalid.name = "wood_painted#abcdef".into(),
                1 => invalid.base_color[0] = 0.5,
                _ => check.indices.swap(0, 1),
            }
            let before = check.clone();
            assert!(!kit.form(&mut check, &table, &invalid, &mut images));
            assert_eq!(check, before);
        }
        assert!(kit.form(&mut m, &table, &src, &mut images), "wall {k}");
        assert!(
            m.positions.starts_with(&original.positions)
                && m.indices.starts_with(&original.indices)
        );
        assert_eq!(m.material.base_color, [1.; 4]);
        assert_eq!(m.base_color_image, Some(0));
        assert!(m.is_textured());
        let [r, g, b] = ink(&images[0], [m.uvs[0][0], 0.5]);
        assert!(r < g && g < b && b > 80);
        let mut crowns = 0;
        for (pos, uv) in m
            .positions
            .iter()
            .zip(&m.uvs)
            .skip(original.positions.len())
        {
            assert!(pos[2] <= height && pos[2] >= 0.);
            if pos[2] == height {
                crowns += 1;
                assert!(ink(&images[0], *uv).into_iter().all(|v| v >= 200));
            }
        }
        assert_eq!(crowns, original.positions.len() / 2 + 2);
    }
    assert_eq!(images.len(), 1);
}

#[test]
fn req_vis_001_rolled_bends_share_a_cut_plane() {
    for p in [[0.1, 0.1, 0.035], [0.05, -0.1, 0.035], [0.12, 0., 0.035]] {
        let mut m = mesh("visual:walls[2]", PartMesh::default());
        let a = [0., 0., 0.035];
        let b = [0.1, 0., 0.035];
        for [x, y, z] in [a, b, b, a, b, p, p, b] {
            let lo = m.positions.len() % 4 < 2;
            m.positions.push([x, y, if lo { 0. } else { z }]);
        }
        m.indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        m.normals.resize(8, [0., -1., 0.]);
        period::trim(&mut m, &mut 2, false);
        // Each shoulder vertex must have an exactly matching point on
        // the adjacent segment. A pair of square cuts leaves a wedge.
        for &q in &m.positions[8..] {
            if (q[0] - b[0]).hypot(q[1] - b[1]) < 0.006 {
                assert_eq!(m.positions[8..].iter().filter(|&&r| r == q).count() % 2, 0);
            }
        }
    }
}

#[test]
fn req_vis_002_formed_parts_keep_the_generated_moving_faces() {
    let (table, scene) = generated!("apex_circuit");
    let mut kit = Finishes::for_table(&table, None);
    let mut images = vec![];
    let mut plates = 0;
    let mut rings = 0;
    for node in scene.meshes.iter().filter(|m| {
        ["mech:sling_left", "mech:sling_right", "mech:bumper_1"]
            .iter()
            .any(|id| m.name.contains(id))
    }) {
        let (mut m, material) = part(&scene, &node.name);
        let before = m.clone();
        let mut repainted = material.clone();
        repainted.base_color[0] = 0.49;
        assert!(!kit.form(&mut m, &table, &repainted, &mut images));
        assert_eq!(m, before);
        let formed = kit.form(&mut m, &table, &material, &mut images);
        assert!(m.positions.starts_with(&before.positions));
        assert!(m.indices.starts_with(&before.indices));
        if m.name.ends_with(".ring") {
            rings += 1;
            assert!(formed);
            let [x, y, _] = table
                .mechs
                .iter()
                .find(|m| m.id == "bumper_1")
                .unwrap()
                .position
                .unwrap()
                .map(|d| d * 0.001);
            let new = &m.positions[before.positions.len()..];
            assert!(m.is_textured() && !new.is_empty());
            assert!(new.iter().all(|[a, b, z]| {
                (0.02739..=0.03001).contains(&(a - x).hypot(b - y)) && *z <= 0.032
            }));
            // The full inner chord stays clear of the stationary
            // 27 mm radius cap regardless of vertical displacement.
            for i in (1..new.len()).step_by(2) {
                let p = new[i];
                let q = new[(i + 2) % new.len()];
                assert!(((p[0] + q[0]) * 0.5 - x).hypot((p[1] + q[1]) * 0.5 - y) > 0.0273);
            }
            let mut bad = before.clone();
            bad.positions[1][2] += 0.001;
            assert!(!pressings::bumper_ring(&mut bad));
            kit.remaining_rings = 0;
            let mut capped = before.clone();
            assert!(!kit.form(&mut capped, &table, &material, &mut images));
            assert_eq!(capped.positions, before.positions);
        } else if m.name.starts_with("visual:mech:sling_") {
            plates += 1;
            assert!(formed);
            assert!(m.is_textured(), "{}", m.name);
            let cover = m.name.ends_with("#cover");
            assert!(m.uvs.iter().all(|[_, v]| (*v < 0.5) == cover));
            let j = if cover { 16 } else { 0 };
            assert!((m.uvs[j][0] - m.uvs[j + 1][0]).abs() < 1e-4);
            assert!((m.uvs[j + 1][1] - m.uvs[j + 2][1]).abs() < 1e-4);
            let tex = &images[m.base_color_image.unwrap()];
            if cover {
                // The white edge is the table's plastic (gloss black on
                // this table's livery, ivory on the shared kit).
                assert_eq!(ink(tex, [0.5, 0.25]), kit.light);
                assert_ne!(kit.light, IVORY);
            } else {
                assert!(ink(tex, [0.5, 0.75])[0] < 25);
            }
            let mut custom = Finishes::new(&[]);
            let mut unstyled = before.clone();
            assert!(!custom.form(&mut unstyled, &table, &material, &mut images));
            assert_eq!(unstyled, before);
        } else {
            assert!(!formed);
            assert_eq!(m, before);
        }
    }
    assert_eq!((plates, rings), (4, 1));
}

#[test]
fn req_vis_002_post_seat_and_screw_clear_the_rolling_ball() {
    let (mut table, scene) = generated!("sky_deck");
    let mut kit = Finishes::for_table(&table, None);
    let mut images = vec![];
    let (post, g) = part(&scene, "visual:posts[0]");
    let mut m = post.clone();
    assert!(kit.form(&mut m, &table, &g, &mut images));
    let n = post.positions.len();
    assert!(m.positions.starts_with(&post.positions));
    assert!(m.indices.starts_with(&post.indices));
    assert_eq!(m.positions.len(), n + 24);
    let [x0, y, _] = post.positions[0];
    let r = (x0 - post.positions[n / 3][0]) * 0.5;
    let x = x0 - r;
    // At each radial distance use the lowest point of a 27 mm ball
    // tangent to the post. Even the highest land retains 5 mm of air.
    for [a, b, z] in &m.positions[n..] {
        let d = (a - x).hypot(b - y);
        assert!(d <= r + 0.00251 && (0.0001..=0.0005).contains(z));
        let horizontal = (0.0135 + r - d).min(0.0135);
        assert!(0.0135 - (0.0135_f32.powi(2) - horizontal * horizontal).sqrt() - z > 0.005);
    }
    assert!(m.uvs[..n].iter().all(|p| p[0] < 0.73));
    assert!(m.uvs[n..].iter().all(|p| p[0] > 0.8));
    let tex = &images[m.base_color_image.unwrap()];
    // The seat is the table's plated metal (this livery's drab steel).
    assert_eq!(ink(tex, [0.89, 0.5]), kit.metal);
    assert_ne!(kit.metal, SILVER);
    assert_eq!(ink(tex, [0.89, 0.97]), INK);
    let (mut cap, g) = part(&scene, "visual:posts[0]#cap");
    let before = cap.clone();
    assert!(kit.form(&mut cap, &table, &g, &mut images));
    assert_eq!(cap.positions, before.positions);
    let k = cap.positions.len() / 3 * 2;
    assert_eq!(cap.normals[..k], before.normals[..k]);
    assert!(cap.normals[k..].iter().all(|v| (v[2] - 0.8).abs() < 1e-5));
    // Period boards opt into fixed grounding via their motif. The
    // footprint fades away from the post and preserves alpha.
    table.meta.id = "penny_fair".into();
    table.theme.as_mut().unwrap().motif = Some("penny_fair".into());
    table.mechs.clear(); // isolate this footprint from the left sling
    let (mut floor, _) = part(&scene, "floor");
    floor.base_color_image = Some(0);
    let (fixed, _) = part(&scene, "posts[0]");
    let mut paper = ImageData {
        width: 514,
        height: 1070,
        rgba8: vec![255; 4 * 514 * 1070],
    };
    super::super::dressing::contact_shade(
        &table,
        &[floor, fixed],
        std::slice::from_mut(&mut paper),
    );
    let i = 4 * ((1070. - 1000. * y) as usize * 514 + (1000. * x) as usize);
    assert!(paper.rgba8[i] < 110 && paper.rgba8[i + 4 * 8] > paper.rgba8[i]);
    assert_eq!(paper.rgba8[i + 3], 255);
    assert_eq!(paper.rgba8[i + 4 * 17], 255);
}

#[test]
fn req_vis_001_ramp_wires_and_bridge_clips_meet_their_mounts() {
    let (table, scene) = generated!("sky_deck");
    let mut parts = vec![part(&scene, "decks[0]").0];
    super::super::dressing::append(&table, &mut parts, |_| None);
    let finish = |name: &str| &parts.iter().find(|m| m.name == name).unwrap().positions;
    let wire = part(&scene, "visual:ramp_wire").0;
    let z = parts[0].positions[0][2];
    for x in [0.1685, 0.1815] {
        // Intersect the exported wire triangles with the actual deck
        // plane. Every intersection must be inside the pressed aperture.
        let slot: Vec<_> = finish("scenery_1")
            .iter()
            .copied()
            .filter(|p| {
                (p[0] - x).abs() < 0.003
                    && (p[1] - 0.6155).abs() < 0.014
                    && (p[2] - z - 0.00005).abs() < 1e-6
            })
            .collect();
        assert_eq!(slot.len(), 12);
        let mut crossings = 0;
        for tri in wire.indices.chunks_exact(3) {
            for i in 0..3 {
                let a = wire.positions[tri[i] as usize];
                let b = wire.positions[tri[(i + 1) % 3] as usize];
                if a[2] < z && b[2] >= z && (a[0] - x).abs() < 0.005 {
                    let t = (z - a[2]) / (b[2] - a[2]);
                    let u = a[0] + t * (b[0] - a[0]);
                    let v = a[1] + t * (b[1] - a[1]);
                    for (p, q) in slot.iter().zip(slot.iter().cycle().skip(1)) {
                        assert!((q[0] - p[0]) * (v - p[1]) >= (q[1] - p[1]) * (u - p[0]));
                    }
                    crossings += 1;
                }
            }
        }
        assert!(crossings > 8);
    }
    // Six spring clips go from a socket on the upper acrylic to the
    // underside of the fascia rail, staying above the lower truss.
    let steel = finish("scenery_0");
    for i in 0..6 {
        let x = 0.263 + i as f32 * 0.032;
        for dx in [-0.0023, 0.0023] {
            for (y, h) in [(0.775, 0.06505), (0.763, 0.04965)] {
                assert!(steel.iter().any(|p| {
                    (p[0] - x - dx).abs() < 1e-6
                        && (p[1] - y).abs() < 1e-6
                        && (p[2] - h).abs() < 1e-6
                }));
            }
        }
    }
}

#[test]
fn req_vis_002_short_posts_keep_their_height_and_draw_budget() {
    let (table, scene) = generated!("feature_lab");
    let mut kit = Finishes::for_table(&table, None);
    let mut images = vec![];
    for k in 0..3 {
        let (mut post, material) = part(&scene, &format!("visual:posts[{k}]"));
        let n = post.indices.len();
        let mut malformed = post.clone();
        malformed.indices.pop();
        assert!(!kit.form(&mut malformed, &table, &material, &mut images));
        assert!(kit.form(&mut post, &table, &material, &mut images));
        assert_eq!(post.indices.len(), n + 24 * 3);
        assert!(post.positions.iter().all(|p| p[2] <= 0.02901));
        let (mut head, material) = part(&scene, &format!("visual:posts[{k}]#cap"));
        assert!(kit.form(&mut head, &table, &material, &mut images));
        assert!(
            head.positions
                .iter()
                .all(|p| (0.02899..=0.03051).contains(&p[2]))
        );
    }
    assert_eq!(images.len(), 2);
}

#[test]
fn req_vis_003_moulding_preserves_the_authored_rubber() {
    let (table, scene) = generated!("sky_deck");
    let mut kit = Finishes::for_table(&table, None);
    let mut images = vec![];
    let (band, g) = part(&scene, "visual:flipper:lower_left#rubber");
    assert_eq!(g.name, "rubber_black");
    for (id, tint) in [
        ("rubber_black", g.base_color),
        ("rubber_red", [0.67, 0.04, 0.02, 1.]),
    ] {
        let mut m = band.clone();
        m.material.base_color = tint;
        kit.apply(&mut m, id, &mut images);
        assert_eq!(m.material.base_color, tint);
        let tex = &images[m.base_color_image.unwrap()];
        assert_eq!(ink(tex, [0.5, 0.5]), [255; 3]);
        let [r, g, b] = ink(tex, [0.5, 0.01]);
        assert!(r == g && g == b && b < 160);
    }
    assert_eq!(images.len(), 1);
}

proptest::proptest! {
    #[test]
    fn mitre_preserves_both_radii(a in -PI..PI, b in -PI..PI, length in 0.0071_f32..0.1) {
        let p = [0.,0.,0.035];
        let before = [-length*a.cos(), -length*a.sin(), p[2]];
        let after = [length*b.cos(),length*b.sin(),p[2]];
        if let Some([u,v]) = mitre(before,p,after) {
            for angle in [a,b] {
                proptest::prop_assert!((v * angle.cos() - u * angle.sin() - 1.).abs() < 1e-5);
            }
            proptest::prop_assert!(u.hypot(v) <= 2.0001);
        }
    }
}

/// Flush lamp inserts carry the playfield's lacquer (its clear coat and
/// clear-coat roughness) and nothing else gains it: not a mesh without a
/// lamp, not a raised lamp dome, not a transparent lens, and not an insert
/// that already has its own clear coat. `MaterialKind::params` stays as it
/// is: the lacquer is applied to the resolved mesh only.
#[test]
fn flush_lamp_inserts_get_the_playfield_lacquer_only() {
    let (_, scene) = generated!("sky_deck");
    let wood = MaterialKind::PlayfieldWood.params();
    let insert_params = MaterialKind::LightInsert.params();
    assert_eq!(insert_params.clearcoat, 0.0);
    let mut inserts = 0;
    for m in &scene.meshes {
        if m.indices.len() < 3 || m.material.is_none() || m.positions.is_empty() {
            continue;
        }
        let (mut v, _) = part(&scene, &m.name);
        v.material = insert_params;
        if m.name.starts_with("inserts[") {
            v.lamp = Some(0);
            assert!(is_flush_insert(&v), "{} not flush", m.name);
            assert!(lacquer_flush_insert(&mut v));
            assert_eq!(v.material.clearcoat, wood.clearcoat);
            assert_eq!(v.material.clearcoat_roughness, wood.clearcoat_roughness);
            assert_eq!(v.material.lamp_emissive, insert_params.lamp_emissive);
            // Already lacquered: unchanged.
            assert!(!lacquer_flush_insert(&mut v));
            // A lens over the lamp is not an insert face.
            let mut lens = part(&scene, &m.name).0;
            lens.material = insert_params;
            lens.lamp = Some(0);
            lens.transparent = true;
            assert!(!lacquer_flush_insert(&mut lens));
            inserts += 1;
        } else {
            let before = v.material;
            assert!(!lacquer_flush_insert(&mut v), "{} lacquered", m.name);
            assert_eq!(v.material, before);
        }
    }
    assert_eq!(inserts, 7, "Sky Deck has seven inserts");
    // A lamp dome: lamp-driven but not flat.
    let mut dome = mesh(
        "visual:lamp:dome",
        PartMesh {
            positions: vec![[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.0, 0.008]],
            normals: vec![[0.0, -1.0, 0.0]; 3],
            indices: vec![0, 1, 2],
            material: "dome".into(),
        },
    );
    dome.material = insert_params;
    dome.lamp = Some(1);
    assert!(!lacquer_flush_insert(&mut dome));
    assert_eq!(dome.material.clearcoat, 0.0);
}

fn themed_manifest(dir: &str) -> TableManifest {
    let path = format!(
        "{}/../../tables/{dir}/table.toml",
        env!("CARGO_MANIFEST_DIR")
    );
    TableManifest::from_toml_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Each themed table's parts kit has its own colours: every pair of
/// liveries differs visibly in its plastics and in accent and trim, every
/// table loads its own livery, and the printed wing, post, flipper and
/// sling textures differ between every pair of tables.
#[test]
fn themed_tables_have_their_own_finishes() {
    let dirs = [
        "apex_circuit",
        "feature_lab",
        "sky_deck",
        "generations/penny_fair",
        "generations/bell_garden",
        "generations/solar_relay",
        "generations/night_post",
        "generations/deep_current",
    ];
    let mut kits = Vec::new();
    for ((id, motif), dir) in livery::THEMED.into_iter().zip(dirs) {
        let l = livery::Livery::of(id, Some(motif)).expect(id);
        // The id alone, or with another motif, keeps the shared kit.
        assert_eq!(livery::Livery::of(id, None), None);
        assert_eq!(livery::Livery::of(id, Some("custom")), None);
        let table = themed_manifest(dir);
        assert_eq!(table.meta.id, id);
        let kit = Finishes::for_table(&table, None);
        assert_eq!(
            (kit.light, kit.dark, kit.metal, kit.flipper),
            (l.light, l.dark, l.metal, l.flipper),
            "{id}"
        );
        assert_eq!(
            (kit.accent, kit.trim, kit.rubber),
            (l.accent, l.trim, l.rubber),
            "{id}"
        );
        assert_ne!(kit.trim, [78, 198, 248], "{id}: shared trim");
        let prints: Vec<Vec<u8>> = [Print::Wing, Print::Post, Print::Bat, Print::Sling]
            .into_iter()
            .map(|p| kit.image(p).rgba8)
            .collect();
        kits.push((id, l, prints));
    }
    let apart = |a: Ink, b: Ink| (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap() >= 24;
    for (i, (a, la, pa)) in kits.iter().enumerate() {
        for (b, lb, pb) in &kits[i + 1..] {
            assert!(apart(la.light, lb.light), "{a} / {b}: plastics");
            assert!(
                apart(la.accent, lb.accent) || apart(la.trim, lb.trim),
                "{a} / {b}: accent and trim"
            );
            assert_ne!(la.rubber, lb.rubber, "{a} / {b}: rubber");
            for (k, (x, y)) in pa.iter().zip(pb).enumerate() {
                assert_ne!(x, y, "{a} / {b}: print {k}");
            }
        }
    }
}

/// Tables without a livery keep the shared kit: the old inks, and the old
/// fallbacks for a missing palette; a three-colour palette takes its trim
/// from its own second colour rather than the shared blue.
#[test]
fn tables_without_a_livery_keep_the_shared_kit() {
    let kit = Finishes::new(&[]);
    assert_eq!(
        (kit.light, kit.dark, kit.metal, kit.flipper, kit.rubber),
        (IVORY, INK, SILVER, IVORY, livery::KIT_RUBBER)
    );
    assert_eq!((kit.accent, kit.trim), ([245, 74, 36], [78, 198, 248]));
    let three = Finishes::new(&[[1, 2, 3], [40, 50, 60], [7, 8, 9]]);
    assert_eq!((three.accent, three.trim), ([7, 8, 9], [40, 50, 60]));
    let four = Finishes::new(&[[1, 2, 3], [40, 50, 60], [7, 8, 9], [90, 91, 92]]);
    assert_eq!((four.accent, four.trim), ([7, 8, 9], [90, 91, 92]));
    // A themed table's id under another motif is a custom table.
    let mut table = themed_manifest("apex_circuit");
    table.theme.as_mut().unwrap().motif = Some("custom".into());
    let custom = Finishes::for_table(&table, None);
    assert_eq!((custom.light, custom.metal), (IVORY, SILVER));
}
