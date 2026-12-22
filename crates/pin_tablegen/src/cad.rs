//! Engineering interchange from the built scene, with part placement applied.
use crate::layout::CliError;
use glam::Vec3;
use pin_assets::{GltfScene, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f32, min_f32};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// Run the CAD export command with the arguments following `cad`.
///
/// # Errors
/// Returns usage, input validation or export errors.
pub fn run(args: &[String]) -> Result<String, CliError> {
    let [bundle, flag, dest] = args else {
        return Err(usage());
    };
    if flag != "--out" {
        return Err(usage());
    }
    let load = || -> Result<_, pin_assets::AssetError> {
        let vfs = Vfs::open(Path::new(bundle))?;
        let table = load_table(&vfs)?;
        let scene = load_gltf(&vfs, &table.manifest.meta.playfield_mesh)?;
        Ok((
            scene,
            pin_assets::validate::driven_colliders(&table.manifest),
        ))
    };
    let (scene, driven) = load().map_err(|e| CliError::Failed(format!("{bundle}: {e}")))?;
    export(&scene, Path::new(dest), &driven)
        .map_err(|e| CliError::Failed(format!("{dest}: {e}")))?;
    Ok(format!(
        "Exported {} playfield primitives in mm to {dest}",
        scene.meshes.len()
    ))
}

fn usage() -> CliError {
    CliError::Usage("usage: pin_tablegen cad <bundle> --out <new-directory>".into())
}

// Generated details share the same owner as the body they dress. Do not
// collapse spline identifiers containing dots or numbered layout elements.
fn owner(name: &str) -> &str {
    let name = name.strip_prefix("visual:").unwrap_or(name);
    let name = name.split('#').next().unwrap_or(name);
    if name.starts_with("mech:") {
        return name.rsplit_once('.').map_or(name, |(base, _)| base);
    }
    name
}

fn csv(text: &str) -> String {
    // Avoid spreadsheet formulas in names supplied by a foreign bundle.
    let prefix = if text.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!(
        "\"{prefix}{}\"",
        text.replace(['\r', '\n', '\t'], " ").replace('"', "\"\"")
    )
}

fn positions(mesh: &MeshData) -> io::Result<Vec<Vec3>> {
    let m = &mesh.transform;
    mesh.positions
        .iter()
        .map(|p| {
            let mm = Vec3::from_array(std::array::from_fn(|i| {
                (m[0][i] * p[0] + m[1][i] * p[1] + m[2][i] * p[2] + m[3][i]) * 1000.
            }));
            if !mm.is_finite() || mm.to_array().iter().any(|v| v.abs() > 1e6) {
                return Err(io::Error::other(
                    "invalid transformed vertex or outside ±1 km",
                ));
            }
            Ok(mm)
        })
        .collect()
}

fn file(out: &Path, name: &str) -> io::Result<BufWriter<File>> {
    Ok(BufWriter::new(File::create_new(out.join(name))?))
}

fn dxf(out: &Path, name: &str, layers: &BTreeSet<String>) -> io::Result<BufWriter<File>> {
    let mut w = file(out, name)?;
    writeln!(
        w,
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n9\n$HANDSEED\n5\n800000\n9\n$INSUNITS\n70\n4\n0\nENDSEC"
    )?;
    writeln!(
        w,
        "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n5\n2\n100\nAcDbSymbolTable\n70\n{}",
        layers.len()
    )?;
    for (i, layer) in layers.iter().enumerate() {
        let key = 16 + i;
        let color = if layer.starts_with('C') { 1 } else { 5 };
        writeln!(
            w,
            "0\nLAYER\n5\n{key:X}\n330\n2\n100\nAcDbSymbolTableRecord\n100\nAcDbLayerTableRecord\n2\n{layer}\n70\n0\n62\n{color}\n6\nCONTINUOUS"
        )?;
    }
    writeln!(w, "0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES")?;
    Ok(w)
}

fn point(w: &mut impl Write, i: usize, p: Vec3) -> io::Result<()> {
    for (axis, v) in p.to_array().iter().enumerate() {
        writeln!(w, "{}\n{v:.4}", 10 * (axis + 1) + i)?;
    }
    Ok(())
}

// One row per degree of freedom, regardless of the material count.
// Keep linear and angular units separate so measurements are unambiguous.
fn export_axes(out: &Path, mounts: &[pin_assets::validate::SpringMount]) -> io::Result<()> {
    let mut w = file(out, "suspensions.csv")?;
    writeln!(
        w,
        "owner,kind,order,pivot_x_mm,pivot_y_mm,pivot_z_mm,axis_x,axis_y,axis_z,mass_kg,stiffness_n_m,damping_ns_m,travel_mm,inertia_kg_m2,stiffness_nm_rad,damping_nms_rad,travel_deg,transverse_inertia_kg_m2"
    )?;
    for s in mounts {
        let id = csv(&s.owner);
        let [px, py, pz] = s.pivot_mm;
        for (i, a) in s.linear.iter().enumerate() {
            let [x, y, z] = a.axis;
            writeln!(
                w,
                "{id},linear,{i},{px},{py},{pz},{x},{y},{z},{},{},{},{},,,,,",
                s.mass_kg, a.stiffness_n_m, a.damping_ns_m, a.travel_mm
            )?;
        }
        let transverse = if let [a, b] = s.angular.as_slice() {
            s.transverse_inertia_kg_m2
                .unwrap_or(a.inertia_kg_m2 + b.inertia_kg_m2)
                .to_string()
        } else {
            String::new()
        };
        for (i, a) in s.angular.iter().enumerate() {
            let [x, y, z] = a.axis;
            writeln!(
                w,
                "{id},angular,{i},{px},{py},{pz},{x},{y},{z},{},,,,{},{},{},{},{transverse}",
                s.mass_kg, a.inertia_kg_m2, a.stiffness_nm_rad, a.damping_nms_rad, a.travel_deg
            )?;
        }
    }
    w.flush()
}

/// Export a scene in millimetres to a new directory with DXF views and CSV reports.
/// Pass the set from `pin_assets::validate::driven_colliders` for the same table.
///
/// # Errors
/// Returns an error for invalid geometry, exceeded budgets or filesystem failures.
/// A failed export removes the directory it created. An existing one is refused
/// and left untouched.
pub fn export(scene: &GltfScene, out: &Path, driven: &BTreeSet<String>) -> io::Result<()> {
    // Limit both output expansion and per-primitive edge set storage.
    let count: usize = scene.meshes.iter().map(|m| m.indices.len() / 3).sum();
    if !(1..=500_000).contains(&count) {
        return Err(io::Error::other("CAD export requires 1..500000 triangles"));
    }
    let mounts = pin_assets::validate::spring_mounts(scene).map_err(io::Error::other)?;
    let mut springs = vec![None; scene.meshes.len()];
    for mount in &mounts {
        for &i in &mount.mesh_indices {
            springs[i] = Some(mount);
        }
    }
    let mut owners = BTreeMap::new();
    let layers: Vec<_> = scene
        .meshes
        .iter()
        .map(|m| {
            let next = owners.len() + 1;
            let id = owners.entry(owner(&m.name)).or_insert(next);
            let role = if m.extras.collider { 'C' } else { 'V' };
            format!("{role}{}_P{id:04}", m.extras.collision_layer.unwrap_or(0))
        })
        .collect();
    fs::create_dir(out)?;
    // The writers are closed when this returns, so the folder can be removed.
    write_files(scene, out, driven, &mounts, springs, layers).inspect_err(|_| {
        let _ = fs::remove_dir_all(out);
    })
}

/// Writes every export file into the new directory `out`.
fn write_files(
    scene: &GltfScene,
    out: &Path,
    driven: &BTreeSet<String>,
    mounts: &[pin_assets::validate::SpringMount],
    springs: Vec<Option<&pin_assets::validate::SpringMount>>,
    layers: Vec<String>,
) -> io::Result<()> {
    let names = layers.iter().cloned().collect();
    export_axes(out, mounts)?;
    let mut inventory = file(out, "parts.csv")?;
    writeln!(
        inventory,
        "owner,node,dxf_layer,finish,hit_switch,triangles,min_x_mm,min_y_mm,min_z_mm,max_x_mm,max_y_mm,max_z_mm,width_mm,length_mm,height_mm,mount,axis_x,axis_y,axis_z,mass_kg,stiffness_n_m,damping_ns_m,travel_mm,swept_min_x_mm,swept_min_y_mm,swept_min_z_mm,swept_max_x_mm,swept_max_y_mm,swept_max_z_mm"
    )?;
    let mut solid = dxf(out, "playfield.dxf", &names)?;
    let mut views = [
        (dxf(out, "plan.dxf", &names)?, 0, 1),
        (dxf(out, "front.dxf", &names)?, 0, 2),
        (dxf(out, "side.dxf", &names)?, 1, 2),
    ];
    let mut handle = 0x10000_u32;
    for ((mesh, layer), spring) in scene.meshes.iter().zip(layers).zip(springs) {
        let points = positions(mesh)?;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut edges = BTreeSet::new();
        for face in mesh.indices.chunks_exact(3) {
            writeln!(
                solid,
                "0\n3DFACE\n5\n{handle:X}\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbFace"
            )?;
            handle += 1;
            for i in 0..3 {
                let a = face[i];
                let b = face[(i + 1) % 3];
                let p = *points
                    .get(a as usize)
                    .ok_or_else(|| io::Error::other("invalid index"))?;
                for axis in 0..3 {
                    lo[axis] = min_f32(lo[axis], p[axis]);
                    hi[axis] = max_f32(hi[axis], p[axis]);
                }
                point(&mut solid, i, p)?;
                if i == 2 {
                    point(&mut solid, 3, p)?;
                }
                edges.insert((a.min(b), a.max(b)));
            }
        }
        if edges.is_empty() {
            continue;
        }
        for (a, b) in edges {
            for (view, x, y) in &mut views {
                let project = |p: Vec3| Vec3::new(p[*x], p[*y], 0.);
                let (start, end) = (project(points[a as usize]), project(points[b as usize]));
                if start != end {
                    writeln!(
                        view,
                        "0\nLINE\n5\n{handle:X}\n100\nAcDbEntity\n8\n{layer}\n100\nAcDbLine"
                    )?;
                    handle += 1;
                    point(view, 0, start)?;
                    point(view, 1, end)?;
                }
            }
        }
        let finish = mesh
            .material
            .and_then(|i| scene.materials.get(i))
            .map_or("", |m| m.name.as_str());
        write!(
            inventory,
            "{},{},{layer},{},{},{}",
            csv(owner(&mesh.name)),
            csv(&mesh.name),
            csv(finish),
            csv(mesh.extras.hit_switch.as_deref().unwrap_or("")),
            mesh.indices.len() / 3
        )?;
        for xyz in [lo, hi, hi - lo] {
            for value in xyz.to_array() {
                write!(inventory, ",{value:.4}")?;
            }
        }
        if let Some(s) = spring {
            if s.is_suspension {
                write!(inventory, ",suspension,,,,{},,,", s.mass_kg)?;
            } else {
                let [x, y, z] = s.axis;
                write!(
                    inventory,
                    ",spring,{x},{y},{z},{},{},{},{}",
                    s.mass_kg, s.stiffness_n_m, s.damping_ns_m, s.travel_mm
                )?;
            }
            let mut low = Vec3::splat(f32::INFINITY);
            let mut high = -low;
            for p in &points {
                let (a, b) = s.travel_bounds_mm(p.to_array());
                for axis in 0..3 {
                    low[axis] = min_f32(low[axis], a[axis]);
                    high[axis] = max_f32(high[axis], b[axis]);
                }
            }
            for xyz in [low, high] {
                for v in xyz.to_array() {
                    write!(inventory, ",{v:.4}")?;
                }
            }
        } else {
            let id = owner(&mesh.name);
            let kind =
                if id.starts_with("mech:") || id.starts_with("flipper:") || driven.contains(id) {
                    "mechanism"
                } else {
                    "surface"
                };
            write!(inventory, ",{kind},,,,,,,,,,,,,")?;
        }
        writeln!(inventory)?;
    }
    inventory.flush()?;
    for w in views
        .iter_mut()
        .map(|v| &mut v.0)
        .chain(std::iter::once(&mut solid))
    {
        writeln!(w, "0\nENDSEC\n0\nEOF")?;
        w.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformed_rest_geometry_and_layers_are_reproducible() {
        let mesh = MeshData {
            name: "visual:posts[2]#cap".into(),
            positions: vec![[0., 0., 0.], [0.02, 0., 0.], [0., 0.01, 0.005]],
            indices: vec![0, 1, 2],
            transform: [
                [0., 1., 0., 0.],
                [-1., 0., 0., 0.],
                [0., 0., 1., 0.],
                [0.1, 0.2, 0., 1.],
            ],
            ..Default::default()
        };
        let mut body = mesh.clone();
        body.name = "posts[2]".into();
        body.extras.collider = true;
        let scene = GltfScene {
            meshes: vec![mesh, body],
            ..Default::default()
        };
        let tmp = std::env::temp_dir().join(format!("cad-test-{}", std::process::id()));
        fs::create_dir(&tmp).unwrap();
        let a = tmp.join("one");
        let b = tmp.join("two");
        export(&scene, &a, &BTreeSet::new()).unwrap();
        assert!(export(&scene, &a, &BTreeSet::new()).is_err());
        export(&scene, &b, &BTreeSet::new()).unwrap();
        let read = |name: &str| {
            let s = fs::read_to_string(a.join(name)).unwrap();
            assert_eq!(s, fs::read_to_string(b.join(name)).unwrap());
            s
        };
        let csv = read("parts.csv");
        assert!(csv.contains("V0_P0001") && csv.contains("C0_P0001"));
        assert!(
            csv.contains("90.0000,200.0000,0.0000,100.0000,220.0000,5.0000,10.0000,20.0000,5.0000"),
            "{csv}"
        );
        assert_eq!(csv.matches(",surface,").count(), 2);
        let driven = tmp.join("driven");
        export(&scene, &driven, &BTreeSet::from(["posts[2]".into()])).unwrap();
        let report = fs::read_to_string(driven.join("parts.csv")).unwrap();
        assert_eq!(report.matches(",mechanism,").count(), 2);
        assert_eq!(read("playfield.dxf").matches("3DFACE").count(), 2);
        assert!(read("plan.dxf").contains("10\n100.0000\n20\n200.0000"));
        assert!(read("front.dxf").contains("11\n90.0000\n21\n5.0000"));
        assert!(read("side.dxf").contains("11\n200.0000\n21\n5.0000"));
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn failed_export_leaves_no_directory_and_can_be_retried() {
        let tmp = std::env::temp_dir().join(format!("cad-retry-{}", std::process::id()));
        fs::create_dir(&tmp).unwrap();
        let out = tmp.join("cad");
        let mesh = |x: f32| MeshData {
            name: format!("posts[{x}]"),
            positions: vec![[x, 0., 0.], [x + 0.02, 0., 0.], [x, 0.01, 0.005]],
            indices: vec![0, 1, 2],
            transform: [
                [1., 0., 0., 0.],
                [0., 1., 0., 0.],
                [0., 0., 1., 0.],
                [0., 0., 0., 1.],
            ],
            ..Default::default()
        };
        let scene = |meshes| GltfScene {
            meshes,
            ..Default::default()
        };
        // The second mesh is out of range, after the first has been written.
        let bad = scene(vec![mesh(0.), mesh(2000.)]);
        let e = export(&bad, &out, &BTreeSet::new()).unwrap_err();
        assert!(e.to_string().contains("1 km"), "{e}");
        assert!(!out.exists(), "the failed export left its directory");
        export(&scene(vec![mesh(0.)]), &out, &BTreeSet::new()).unwrap();
        // An existing directory is refused and keeps its files.
        let before = fs::read(out.join("parts.csv")).unwrap();
        assert!(export(&bad, &out, &BTreeSet::new()).is_err());
        assert_eq!(fs::read(out.join("parts.csv")).unwrap(), before);
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn spring_envelope_includes_both_stops_on_a_diagonal_axis() {
        let tmp = std::env::temp_dir().join(format!("cad-spring-{}", std::process::id()));
        let mesh = MeshData {
            name: "model:ship#0".into(),
            positions: vec![[0., 0., 0.], [0.02, 0., 0.], [0., 0.01, 0.005]],
            indices: vec![0, 1, 2],
            transform: [
                [1., 0., 0., 0.],
                [0., 1., 0., 0.],
                [0., 0., 1., 0.],
                [0., 0., 0., 1.],
            ],
            extras: pin_assets::NodeExtras {
                collider: true,
                mount_owner: Some("model:ship".into()),
                mount: Some(pin_assets::validate::Mount::Spring {
                    axis: [-3., 4., 0.],
                    mass_kg: 0.2,
                    stiffness_n_m: 200.,
                    damping_ns_m: 0.2,
                    travel_mm: 10.,
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        export(
            &GltfScene {
                meshes: vec![mesh],
                ..Default::default()
            },
            &tmp,
            &BTreeSet::new(),
        )
        .unwrap();
        let report = fs::read_to_string(tmp.join("parts.csv")).unwrap();
        assert!(
            report.contains(
                "spring,-0.6,0.8,0,0.2,200,0.2,10,-6.0000,-8.0000,0.0000,26.0000,18.0000,5.0000"
            ),
            "{report}"
        );
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn suspension_inventory_includes_intermediate_angles_and_independent_guides() {
        let tmp = std::env::temp_dir().join(format!("cad-suspension-{}", std::process::id()));
        let mount: pin_assets::validate::Mount = toml::from_str(r#"
            kind = "suspension"
            pivot_mm = [10.0, 0.0, 0.0]
            mass_kg = 0.25
            linear = [
                {axis=[1.0,0.0,0.0], stiffness_n_m=100.0, damping_ns_m=1.0, travel_mm=3.0},
                {axis=[0.0,1.0,0.0], stiffness_n_m=200.0, damping_ns_m=1.0, travel_mm=5.0}
            ]
            angular = [{axis=[0.0,0.0,1.0], inertia_kg_m2=0.001, stiffness_nm_rad=1.0, damping_nms_rad=0.01, travel_deg=180.0}]
        "#).unwrap();
        let mesh = MeshData {
            name: "model:arm".into(),
            positions: vec![[0.01, 0., 0.], [0.03, 0., 0.], [0.01, 0.01, 0.]],
            indices: vec![0, 1, 2],
            transform: [
                [1., 0., 0., 0.],
                [0., 1., 0., 0.],
                [0., 0., 1., 0.],
                [0., 0., 0., 1.],
            ],
            extras: pin_assets::NodeExtras {
                collider: true,
                mount_owner: Some("model:arm".into()),
                mount: Some(mount),
                ..Default::default()
            },
            ..Default::default()
        };
        export(
            &GltfScene {
                meshes: vec![mesh],
                ..Default::default()
            },
            &tmp,
            &BTreeSet::new(),
        )
        .unwrap();
        let axes = fs::read_to_string(tmp.join("suspensions.csv")).unwrap();
        assert_eq!(axes.lines().count(), 4);
        assert!(axes.lines().all(|row| row.split(',').count() == 18));
        assert!(axes.contains(",angular,0,10,0,0,0,0,1,0.25,,,,0.001,1,0.01,180"));
        let inventory = fs::read_to_string(tmp.join("parts.csv")).unwrap();
        let row: Vec<_> = inventory.lines().nth(1).unwrap().split(',').collect();
        assert_eq!(row[15], "suspension");
        // ±90° gives the Y extremes. Checking just the stops misses both.
        assert_eq!(
            &row[23..],
            &[
                "-13.0000", "-25.0000", "0.0000", "33.0000", "25.0000", "0.0000"
            ]
        );
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn inventory_reports_measured_and_inferred_transverse_moments() {
        let tmp = std::env::temp_dir().join(format!("cad-inertia-{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let mount: pin_assets::validate::Mount = toml::from_str(r#"
            kind = "suspension"
            pivot_mm = [0.0, 0.0, 0.0]
            mass_kg = 0.28
            transverse_inertia_kg_m2 = 0.00018
            angular = [
                {axis=[0.0,0.0,1.0], inertia_kg_m2=0.0002, stiffness_nm_rad=0.6, damping_nms_rad=0.012, travel_deg=12.0},
                {axis=[1.0,0.0,0.0], inertia_kg_m2=0.00012, stiffness_nm_rad=0.4, damping_nms_rad=0.007, travel_deg=15.0}
            ]
        "#).unwrap();
        use pin_assets::validate::{Mount, MountNode, validate_mount_nodes};
        let mut inferred = mount;
        if let Mount::Suspension {
            ref mut transverse_inertia_kg_m2,
            ..
        } = inferred
        {
            *transverse_inertia_kg_m2 = None;
        }
        let mounts = validate_mount_nodes(
            [("model:measured", mount), ("model:inferred", inferred)]
                .into_iter()
                .map(|(name, m)| MountNode {
                    name,
                    layer: 0,
                    triangles: Some(1),
                    mount: Some((name, m)),
                }),
        )
        .unwrap();
        export_axes(&tmp, &mounts).unwrap();
        let axes = fs::read_to_string(tmp.join("suspensions.csv")).unwrap();
        let mut rows = axes.lines();
        assert!(rows.next().unwrap().ends_with(",transverse_inertia_kg_m2"));
        for moment in [0.00018, 0.00018, 0.00032, 0.00032] {
            let row = rows.next().unwrap();
            let actual = row.split(',').nth(17).unwrap().parse::<f32>().unwrap();
            assert!((actual - moment).abs() < 1e-10);
        }
        assert_eq!(rows.next(), None);
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn reject_nonfinite_and_escape_inventory_fields() {
        let bad = MeshData {
            positions: vec![[f32::NAN; 3]],
            ..Default::default()
        };
        assert!(positions(&bad).is_err());
        assert_eq!(csv(" =x\na\"b"), "\"' =x a\"\"b\"");
        assert!(run(&[]).is_err());
    }
}
