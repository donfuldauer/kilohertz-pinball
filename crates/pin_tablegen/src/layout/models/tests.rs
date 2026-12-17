//! SPEC §7.4, REQ-VIS-006. Load generated GLBs with the runtime loader.
use super::*;
use crate::layout::{generate_from_dir, parse_layout, run_cli};
use pin_assets::{Vfs, load_gltf};
use pin_core::schema::table::TableManifest;
use std::fs;

const OBJ: &str =
    "v 0 0 0\nv 1 0 0\nv 0 1 0\nvn 0 0 1\nf -3//1 -2//1 -1//1\nusemtl chrome\nf 3 2 1\n";
const CONFIG: &str = r#"
schema_version = 1
[[finishes]]
id = "paint"
base_color = [0.75,0.5,0.0,1.0]
metallic = 0.2
roughness = 0.7
[[models]]
id = "test"
file = "test.obj"
position_mm = [100.0, 200.0, 0.0]
scale_mm = [50.0, 25.0, 1.0]
rotation_deg = [90.0,0.0,90.0]
look = "paint"
lamp = "l1"
material = "rubber"
hit_switch = "hit"
restitution = 0.45
[[overrides]]
node = "walls[0]"
material = "steel"
restitution = 0.33
hit_switch = "hit"
[[overrides]]
node = "visual:walls[0]"
look = "paint"
"#;

#[test]
fn import_roundtrip() {
    let dir = std::env::temp_dir().join(format!("kp-models-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("test.obj"), OBJ).unwrap();
    let layout_text = r#"
schema_version = 1
[playfield]
width = 514.0
length = 1070.0
wall_height = 28.0
[[walls]]
points = [[0.0,0.0],[0.0,500.0]]
material = "wood"
"#;
    let layout = parse_layout(layout_text).unwrap();
    let table_text = format!(
        "{}\n[[switches]]\nid='hit'\nkind='target'\nnumber=24\n",
        crate::layout::tests::BASE
    );
    let base = TableManifest::from_toml_str(&table_text).unwrap();
    let generate = |config: &str| {
        fs::write(dir.join("models.toml"), config).unwrap();
        generate_from_dir(&layout, &base, &dir, false)
    };
    let g = generate(CONFIG).unwrap();
    assert_eq!(g.glb, generate(CONFIG).unwrap().glb);
    let layout_path = dir.join("layout.toml");
    let table_path = dir.join("table.toml");
    let out = dir.join("out");
    fs::write(&layout_path, layout_text).unwrap();
    fs::write(&table_path, table_text).unwrap();
    run_cli(&[
        layout_path.display().to_string(),
        "--table".into(),
        table_path.display().to_string(),
        "--out".into(),
        out.display().to_string(),
    ])
    .unwrap();
    assert_eq!(fs::read(out.join("playfield.glb")).unwrap(), g.glb);
    let scene = load_gltf(&Vfs::open(&out).unwrap(), "playfield.glb").unwrap();
    let mesh = |name: &str| scene.meshes.iter().find(|m| m.name == name).unwrap();
    let hull = mesh("model:test#0");
    assert!(hull.extras.collider);
    assert_eq!(hull.extras.lamp.as_deref(), Some("l1"));
    assert_eq!(hull.extras.material, Some(Material::Rubber));
    assert_eq!(hull.extras.restitution, Some(0.45));
    assert_eq!(hull.extras.hit_switch.as_deref(), Some("hit"));
    assert_eq!(mesh("model:test#1").extras, hull.extras);
    assert_eq!(
        scene.materials[hull.material.unwrap()].base_color,
        [0.75, 0.5, 0., 1.]
    );
    assert_eq!(mesh("visual:walls[0]").material, hull.material);
    let wall = &mesh("walls[0]").extras;
    assert_eq!(wall.material, Some(Material::Steel));
    assert_eq!(wall.restitution, Some(0.33));
    assert_eq!(wall.hit_switch.as_deref(), Some("hit"));
    for (actual, want) in
        hull.positions
            .iter()
            .zip([[0.1, 0.2, 0.], [0.1, 0.25, 0.], [0.1, 0.2, 0.025]])
    {
        assert!(glam::Vec3::from_array(*actual).distance(want.into()) < 1e-6);
    }
    assert!(hull.normals[0][0] > 0.99999);
    // A replacement visual keeps the owner and the physical wall.
    fs::write(
        dir.join("wall.obj"),
        "v 0 0 0\nv 0 500 0\nv 0 500 28\nv 0 0 28\nf 1 2 3\nf 1 3 4\n",
    )
    .unwrap();
    let replaced = generate(&format!("{CONFIG}file='wall.obj'\n")).unwrap();
    crate::layout::write_bundle(&replaced, &out).unwrap();
    let after = load_gltf(&Vfs::open(&out).unwrap(), "playfield.glb").unwrap();
    let replaced_mesh = |name: &str| after.meshes.iter().find(|m| m.name == name).unwrap();
    assert_eq!(
        replaced_mesh("walls[0]").positions,
        mesh("walls[0]").positions
    );
    assert_eq!(replaced_mesh("visual:walls[0]").positions.len(), 6);
    assert!(generate(&format!("{CONFIG}file='test.obj'\n")).is_err());
    for bad in ["../test.obj", "/test.obj", "missing.obj", "test.png"] {
        assert!(generate(&CONFIG.replace("test.obj", bad)).is_err());
    }
    for (from, to) in [
        ("0.45", "1.2"),
        ("l1", "missing_lamp"),
        ("50.0,", "0.0,"),
        ("hit_switch = \"hit\"", "hit_switch = \"bad\""),
        ("walls[0]", "walls[10]"),
        ("rotation_deg", "unknown"),
        ("0.75", "nan"),
    ] {
        assert!(generate(&CONFIG.replace(from, to)).is_err(), "{from}");
    }
    let textured = CONFIG.split("[[overrides]]").next().unwrap().replace(
        "id = \"paint\"",
        "id = \"paint\"\nbase_color_texture = \"test.png\"",
    );
    let texture = dir.join("test.png");
    fs::write(&texture, b"not a png").unwrap();
    assert!(generate(&textured).is_err());
    image::RgbaImage::from_raw(1, 1, vec![10, 20, 30, 255])
        .unwrap()
        .save(&texture)
        .unwrap();
    assert!(generate(&textured).is_err(), "missing UVs");
    let uv_obj = OBJ.replace(
        "f -3//1 -2//1 -1//1",
        "vt 0 1\nvt 0.5 0.25\nvt 1 1\nf -3/1/1 -2/2/1 -1/3/1",
    );
    fs::write(dir.join("test.obj"), &uv_obj).unwrap();
    generate(&textured).unwrap();
    fs::create_dir_all(out.join("art")).unwrap();
    fs::copy(&texture, out.join("art/playfield.png")).unwrap();
    for art in [true, false] {
        let bundle = generate_from_dir(&layout, &base, &dir, art).unwrap();
        crate::layout::write_bundle(&bundle, &out).unwrap();
        let loaded = load_gltf(&Vfs::open(&out).unwrap(), "playfield.glb").unwrap();
        let model = loaded
            .meshes
            .iter()
            .find(|m| m.name == "model:test#0")
            .unwrap();
        assert_eq!(model.uvs, [[0., 0.], [0.5, 0.75], [1., 0.]]);
        let tex = loaded.materials[model.material.unwrap()]
            .base_color_image
            .unwrap();
        assert_eq!(loaded.images[tex].rgba8, [10, 20, 30, 255]);
        assert_eq!(loaded.images.len(), 1 + usize::from(art));
    }
    // The same sheet on two finishes, followed by a different sheet.
    // Keep an external floor image at slot zero even if its bytes match.
    image::RgbaImage::from_raw(1, 1, vec![80, 60, 40, 255])
        .unwrap()
        .save(dir.join("other.png"))
        .unwrap();
    fs::write(
        dir.join("test.obj"),
        uv_obj.replace(
            "usemtl chrome\nf 3 2 1",
            "usemtl foil\nf 3/3 2/2 1/1\nusemtl glass\nf 2/2 1/1 3/3",
        ),
    )
    .unwrap();
    let shared = format!(
        "{textured}\n[[finishes]]\nid='foil'\nbase_color_texture='test.png'\n\
         base_color=[1.0,1.0,1.0,1.0]\nmetallic=0.8\nroughness=0.4\n\
         [[finishes]]\nid='glass'\nbase_color_texture='other.png'\n\
         base_color=[1.0,1.0,1.0,1.0]\nmetallic=0.0\nroughness=0.1\n"
    );
    generate(&shared).unwrap();
    for art in [true, false] {
        let bundle = generate_from_dir(&layout, &base, &dir, art).unwrap();
        crate::layout::write_bundle(&bundle, &out).unwrap();
        let loaded = load_gltf(&Vfs::open(&out).unwrap(), "playfield.glb").unwrap();
        let finish = |name: &str| loaded.materials.iter().find(|m| m.name == name).unwrap();
        let i = usize::from(art);
        assert_eq!(loaded.images.len(), i + 2);
        assert_eq!(finish("paint").base_color_image, Some(i));
        assert_eq!(finish("foil").base_color_image, Some(i));
        assert_eq!(finish("foil").metallic, 0.8);
        assert_eq!(finish("glass").base_color_image, Some(i + 1));
        assert_eq!(loaded.images[i].rgba8, [10, 20, 30, 255]);
        assert_eq!(loaded.images[i + 1].rgba8, [80, 60, 40, 255]);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn binary_stl_and_rejected_faces() {
    let mut stl = vec![0; 80];
    stl.extend(1u32.to_le_bytes());
    for v in [0f32, 0., 0., 0., 0., 0., 1., 0., 0., 0., 1., 0.] {
        stl.extend(v.to_le_bytes());
    }
    stl.extend([0, 0]);
    let load =
        |bytes: &[u8], name: &str| geometry::parse(bytes, name, [0.; 3], [1000.; 3], [0.; 3]);
    let m = load(&stl, "part.stl").unwrap();
    assert_eq!(m[""].mesh.positions[1], [1., 0., 0.]);
    assert_eq!(m[""].mesh.normals[2], [0., 0., 1.]);
    assert!(load(&stl[..133], "part.stl").is_err());
    for face in ["1 2 0", "-4 2 1", "1 2 3 1", "1 1 1", "1 2 3//2", "1 2 3/1"] {
        assert!(load(format!("{OBJ}f {face}\n").as_bytes(), "part.obj").is_err());
    }
}

proptest::proptest! {
    #[test]
    fn bounded_bytes(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(),0..2048)){
        for file in ["a.stl","a.obj"]{let _=geometry::parse(&bytes,file,[0.;3],[1.;3],[0.;3]);}
        if let Ok(text)=std::str::from_utf8(&bytes){let _=toml::from_str::<Manifest>(text);}
    }
}

#[test]
fn mount_roundtrip_and_invalid_bindings() {
    use pin_assets::validate::{Mount, spring_mounts, validate_mount_drives};
    let dir = std::env::temp_dir().join(format!("kp-springs-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("test.obj"), OBJ).unwrap();
    let layout = parse_layout(
        r#"
schema_version=1
[playfield]
width=514.0
length=1070.0
wall_height=28.0
[[walls]]
points=[[0.0,0.0],[0.0,500.0]]
material="wood"
"#,
    )
    .unwrap();
    let table = format!(
        "{}\n[[switches]]\nid='hit'\nkind='target'\nnumber=24\n",
        crate::layout::tests::BASE
    );
    let base = TableManifest::from_toml_str(&table).unwrap();
    let spring = "mount={kind='spring',axis=[0.0,2.0,0.0],mass_kg=0.1,stiffness_n_m=200.0,damping_ns_m=1.0,travel_mm=10.0}";
    let surface = "mount={kind='surface'}";
    let config = CONFIG.replace("[[models]]", &format!("[[models]]\n{spring}"));
    let config = format!("{config}{spring}\n");
    let generate = |text: &str| {
        fs::write(dir.join("models.toml"), text).unwrap();
        generate_from_dir(&layout, &base, &dir, false)
    };
    let load = |text: &str| {
        let g = generate(text).unwrap();
        crate::layout::write_bundle(&g, &dir).unwrap();
        load_gltf(&Vfs::open(&dir).unwrap(), "playfield.glb").unwrap()
    };
    let fixed = load(&config.replace(spring, surface));
    assert!(spring_mounts(&fixed).unwrap().is_empty());
    assert!(
        fixed
            .meshes
            .iter()
            .any(|m| m.extras.mount == Some(Mount::Surface {}))
    );
    let mut scene = load(&config);
    let mounts = spring_mounts(&scene).unwrap();
    assert_eq!(mounts.len(), 2);
    assert_eq!(mounts[0].owner, "walls[0]");
    assert_eq!(mounts[1].owner, "model:test");
    for m in &mounts {
        assert_eq!(m.mesh_indices.len(), 2);
        assert_eq!(m.axis, [0., 1., 0.]);
        assert_eq!(m.mass_kg, 0.1);
        assert_eq!(m.travel_mm, 10.);
        for &idx in &m.mesh_indices {
            assert_eq!(
                scene.meshes[idx].extras.mount_owner.as_ref(),
                Some(&m.owner)
            );
        }
    }
    let gate =
        TableManifest::from_toml_str(&format!("{table}\n[[mechs]]\nid='walls[0]'\nkind='gate'\n"))
            .unwrap();
    assert!(validate_mount_drives(&scene, &gate).is_err());
    assert!(generate_from_dir(&layout, &gate, &dir, false).is_err());
    scene.meshes[mounts[1].mesh_indices[0]].extras.mount = Some(Mount::Surface {});
    assert!(spring_mounts(&scene).is_err());
    for (old, new) in [
        ("2.0,0.0]", "0.0,0.0]"),
        ("mass_kg=0.1", "mass_kg=0.001"),
        ("stiffness_n_m=200.0", "stiffness_n_m=30000.0"),
        ("damping_ns_m=1.0", "damping_ns_m=55.0"),
        ("travel_mm=10.0", "travel_mm=nan"),
        ("kind='spring'", "kind='surface'"),
    ] {
        assert!(generate(&config.replace(old, new)).is_err(), "{old}");
    }
    assert!(
        generate(&config.replace(
            "[[overrides]]\nnode = \"walls[0]\"",
            &format!("[[overrides]]\n{surface}\nnode = \"walls[0]\"")
        ))
        .is_err()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn suspension_material_groups_and_sweep_warnings() {
    let dir = std::env::temp_dir().join(format!("kp-suspension-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("test.obj"), OBJ).unwrap();
    let layout = parse_layout(
        r#"
schema_version=1
[playfield]
width=514.0
length=1070.0
wall_height=28.0
[[walls]]
points=[[160.0,175.0],[160.0,245.0]]
material="wood"
"#,
    )
    .unwrap();
    let base = crate::layout::tests::base();
    let linear = "{axis=[2.0,0.0,0.0],stiffness_n_m=300.0,damping_ns_m=3.0,travel_mm=12.0}";
    let angular = "{axis=[0.0,0.0,1.0],inertia_kg_m2=0.001,stiffness_nm_rad=0.4,damping_nms_rad=0.01,travel_deg=90.0}";
    let config = format!(
        r#"
schema_version=1
[[models]]
id="jet"
file="test.obj"
position_mm=[100.0,200.0,20.0]
scale_mm=50.0
material="rubber"
look="chrome"
mount={{kind="suspension",pivot_mm=[100.0,200.0,20.0],mass_kg=0.25,linear=[{linear}],angular=[{angular}]}}
"#
    );
    let build = |text: &str| {
        fs::write(dir.join("models.toml"), text).unwrap();
        generate_from_dir(&layout, &base, &dir, false)
    };
    let g = build(&config).unwrap();
    // The model ends at x=150 at rest. Full travel crosses x=160.
    assert!(g.warnings.iter().any(|w| w.message.contains("walls[0]")));
    crate::layout::write_bundle(&g, &dir).unwrap();
    let scene = load_gltf(&Vfs::open(&dir).unwrap(), "playfield.glb").unwrap();
    let mounts = pin_assets::validate::spring_mounts(&scene).unwrap();
    assert_eq!(mounts.len(), 1);
    let m = &mounts[0];
    assert!(m.is_suspension);
    assert_eq!(m.mesh_indices.len(), 2);
    assert_eq!(m.linear[0].axis, [1., 0., 0.]);
    assert_eq!(m.angular[0].travel_deg, 90.);
    assert_eq!(m.pivot_mm, [100., 200., 20.]);
    assert_eq!(
        m.travel_bounds_mm([150., 200., 20.]),
        ([88., 150., 20.], [162., 250., 20.])
    );
    // An unactuated third principal direction still affects the inertia
    // of a tilted two-axis target. Preserve its measured moment in the GLB.
    let second = angular.replace("[0.0,0.0,1.0]", "[1.0,0.0,0.0]");
    let two = config.replace(
        &format!("angular=[{angular}]"),
        &format!("angular=[{angular},{second}],transverse_inertia_kg_m2=0.0015"),
    );
    let tilted = build(&two).unwrap();
    crate::layout::write_bundle(&tilted, &dir).unwrap();
    let scene = load_gltf(&Vfs::open(&dir).unwrap(), "playfield.glb").unwrap();
    let mounts = pin_assets::validate::spring_mounts(&scene).unwrap();
    assert_eq!(mounts[0].transverse_inertia_kg_m2, Some(0.0015));
    assert!(build(&two.replace("0.0015", "0.003")).is_err());
    let no_slide = build(&config.replace(linear, "")).unwrap();
    assert!(no_slide.warnings.is_empty(), "{:?}", no_slide.warnings);
    let common=build(&format!("schema_version=1\n[[overrides]]\nnode='walls[0]'\nmount={{kind='suspension',pivot_mm=[160.0,200.0,0.0],mass_kg=0.3,angular=[{angular}]}}")).unwrap();
    crate::layout::write_bundle(&common, &dir).unwrap();
    let scene = load_gltf(&Vfs::open(&dir).unwrap(), "playfield.glb").unwrap();
    let m = &pin_assets::validate::spring_mounts(&scene).unwrap()[0];
    assert_eq!(m.owner, "walls[0]");
    assert_eq!(m.mesh_indices.len(), 2);
    assert!(m.linear.is_empty());
    for (from, to) in [
        ("0.001", "0.0"),
        ("0.001", "nan"),
        ("travel_deg=90.0", "travel_deg=181.0"),
        ("damping_nms_rad=0.01", "damping_nms_rad=1.0"),
        ("stiffness_nm_rad=0.4", "stiffness_nm_rad=300.0"),
        ("pivot_mm=[100.0", "pivot_mm=[10001.0"),
        ("axis=[0.0,0.0,1.0]", "axis=[0.0,0.0,0.0]"),
        (
            "linear=[",
            "linear=[{axis=[1.0,1.0,0.0],stiffness_n_m=3.0,damping_ns_m=1.0,travel_mm=5.0},",
        ),
    ] {
        assert!(build(&config.replace(from, to)).is_err(), "{from}");
    }
    assert!(build(&config.replace(linear, "").replace(angular, "")).is_err());
    assert!(build(&config.replace(angular, &[angular; 4].join(","))).is_err());
    fs::remove_dir_all(dir).unwrap();
}
