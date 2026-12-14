use super::*;
use crate::pbr::math::{IDENTITY, scale_translation};
use crate::pbr::{MaterialKind, MaterialParams, MeshGeometry, NO_PROBE};
use crate::reflections::{MAX_PROBES, ReflectiveBall};
use proptest::prelude::*;

// ---------------------------------------------------------------------
// ReflectionQuality
// ---------------------------------------------------------------------

#[test]
fn quality_defaults_to_off() {
    assert_eq!(ReflectionQuality::default(), ReflectionQuality::Off);
    assert!(!ReflectionQuality::Off.traces_balls());
    assert!(ReflectionQuality::BallsOnly.traces_balls());
    assert!(!ReflectionQuality::BallsOnly.traces_clear_coat());
    assert!(ReflectionQuality::BallsAndClearCoat.traces_clear_coat());
}

#[test]
fn quality_text_roundtrip() {
    let names = ["off", "balls", "balls_and_clearcoat"];
    for (q, n) in ReflectionQuality::ALL.into_iter().zip(names) {
        assert_eq!(q.to_string(), n);
        assert_eq!(n.parse::<ReflectionQuality>(), Ok(q));
        // Exact match, like the serde form: no trimming, no case folding.
        for bad in [
            format!("  {n} "),
            format!("{n} "),
            format!(" {n}"),
            n.to_uppercase(),
            format!("  {} ", n.to_uppercase()),
        ] {
            assert_eq!(
                bad.parse::<ReflectionQuality>(),
                Err(ParseReflectionQualityError(bad.clone()))
            );
        }
    }
    let e = "ball".parse::<ReflectionQuality>().unwrap_err();
    assert_eq!(e, ParseReflectionQualityError("ball".into()));
    assert!(e.to_string().contains("balls_and_clearcoat"));
    assert!("".parse::<ReflectionQuality>().is_err());
}

#[test]
fn quality_serde_roundtrip() {
    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct S {
        q: ReflectionQuality,
    }
    for q in ReflectionQuality::ALL {
        let text = toml::to_string(&S { q }).unwrap();
        assert_eq!(text.trim(), format!("q = \"{q}\""));
        assert_eq!(toml::from_str::<S>(&text).unwrap(), S { q });
    }
    assert!(toml::from_str::<S>("q = \"BallsOnly\"").is_err());
}

proptest! {
    #[test]
    fn quality_parse_is_total_and_canonical(s in ".{0,24}") {
        match s.parse::<ReflectionQuality>() {
            Ok(q) => prop_assert!(q.as_str() == s),
            Err(e) => prop_assert_eq!(e.0, s),
        }
    }

    #[test]
    fn quality_display_parse_roundtrip(i in 0usize..3) {
        let q = ReflectionQuality::ALL[i];
        prop_assert_eq!(q.to_string().parse::<ReflectionQuality>(), Ok(q));
    }

    #[test]
    fn cutoff_choice_is_monotone(a in -1.0f32..2.0, b in -1.0f32..2.0, cutoff in 0.0f32..1.0) {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if reflection_choice(lo, cutoff) == ReflectionChoice::Probe {
            prop_assert_eq!(reflection_choice(hi, cutoff), ReflectionChoice::Probe);
        }
        if reflection_choice(hi, cutoff) == ReflectionChoice::Ray {
            prop_assert_eq!(reflection_choice(lo, cutoff), ReflectionChoice::Ray);
        }
        let want = if a > cutoff { ReflectionChoice::Probe } else { ReflectionChoice::Ray };
        prop_assert_eq!(reflection_choice(a, cutoff), want);
    }
}

#[test]
fn cutoff_edges() {
    let c = DEFAULT_RAY_ROUGHNESS_CUTOFF;
    assert_eq!(c, 0.3);
    assert_eq!(RayQueryConfig::default().ray_roughness_cutoff, 0.3);
    assert_eq!(reflection_choice(c, c), ReflectionChoice::Ray);
    assert_eq!(
        reflection_choice(f32::from_bits(c.to_bits() + 1), c),
        ReflectionChoice::Probe
    );
    assert_eq!(reflection_choice(0.0, c), ReflectionChoice::Ray);
    assert_eq!(reflection_choice(f32::NAN, c), ReflectionChoice::Probe);
    assert_eq!(reflection_choice(0.1, f32::NAN), ReflectionChoice::Probe);
    assert_eq!(reflection_choice(f32::INFINITY, c), ReflectionChoice::Probe);
}

// ---------------------------------------------------------------------
// Path selection
// ---------------------------------------------------------------------

#[test]
fn path_selection_with_fake_capability() {
    use ReflectionQuality::*;
    let caps = |ray_query, device_lost| RayCaps {
        ray_query,
        device_lost,
    };
    for rq in [false, true] {
        for lost in [false, true] {
            assert_eq!(
                choose_reflection_path(Off, &caps(rq, lost)),
                ReflectionPath::Probes(FallbackReason::QualityOff)
            );
        }
    }
    for q in [BallsOnly, BallsAndClearCoat] {
        assert_eq!(
            choose_reflection_path(q, &caps(false, false)),
            ReflectionPath::Probes(FallbackReason::FeatureAbsent)
        );
        assert_eq!(
            choose_reflection_path(q, &caps(true, true)),
            ReflectionPath::Probes(FallbackReason::DeviceLost)
        );
        assert_eq!(
            choose_reflection_path(q, &caps(false, true)),
            ReflectionPath::Probes(FallbackReason::DeviceLost)
        );
        assert_eq!(
            choose_reflection_path(q, &caps(true, false)),
            ReflectionPath::RayQuery
        );
    }
    assert!(!RayCaps::default().supports_ray_query());
    assert!(!RayCaps::default().device_lost());
}

#[test]
fn fallback_reasons_read_well() {
    for r in [
        FallbackReason::QualityOff,
        FallbackReason::FeatureAbsent,
        FallbackReason::DeviceLost,
        FallbackReason::RuntimeError,
    ] {
        assert!(!r.to_string().is_empty());
    }
    assert!(
        FallbackReason::FeatureAbsent
            .to_string()
            .contains("EXPERIMENTAL_RAY_QUERY")
    );
    let e = RayQueryError::FeatureAbsent {
        adapter: "x".into(),
    };
    assert_eq!(e.reason(), FallbackReason::FeatureAbsent);
    assert!(e.to_string().contains("EXPERIMENTAL_RAY_QUERY"));
    assert_eq!(
        RayQueryError::QualityOff.reason(),
        FallbackReason::QualityOff
    );
    let m = RayQueryError::InvalidMesh("bad".into());
    assert_eq!(m.reason(), FallbackReason::RuntimeError);
    assert!(m.to_string().contains("bad"));
    let g = RayQueryError::Gpu(crate::gpu::GpuError::InvalidArgument("x".into()));
    assert_eq!(g.reason(), FallbackReason::RuntimeError);
    assert!(g.to_string().contains("setup"));
}

#[test]
fn fallback_is_logged_once() {
    let printed = (0..3).filter(|_| select::log_fallback_once("test")).count();
    assert!(printed <= 1);
    assert!(!select::log_fallback_once("again"));
}

// ---------------------------------------------------------------------
// Layer planning
// ---------------------------------------------------------------------

fn ball_draw(kind: MaterialKind, roughness: f32) -> PlanDraw {
    PlanDraw {
        material: MaterialParams {
            roughness,
            ..kind.params()
        },
        model: IDENTITY,
        transparent: false,
        mesh_top: Some(0.0135),
    }
}

fn playfield(cc_roughness: f32, model: crate::pbr::math::Mat4) -> PlanDraw {
    PlanDraw {
        material: MaterialParams {
            clearcoat_roughness: cc_roughness,
            ..MaterialKind::PlayfieldWood.params()
        },
        model,
        transparent: false,
        mesh_top: Some(0.0),
    }
}

fn ball(draw: usize, x: f32) -> ReflectiveBall {
    ReflectiveBall {
        position: [x, 0.0, 0.0135],
        radius: 0.0135,
        draw,
    }
}

#[test]
fn plan_off_traces_nothing() {
    let draws = [ball_draw(MaterialKind::ChromeSteel, 0.06)];
    let mut plan = LayerPlan::default();
    plan_layers(
        ReflectionQuality::Off,
        0.3,
        &draws,
        &[ball(0, 0.0)],
        &mut plan,
    );
    assert!(!plan.traced);
    assert!(plan.jobs.is_empty());
    assert_eq!(plan.draw_layers, [NO_PROBE]);
}

#[test]
fn plan_balls_only() {
    let draws = [
        ball_draw(MaterialKind::ChromeSteel, 0.06),
        ball_draw(MaterialKind::ChromeSteel, 0.5),
        playfield(0.06, IDENTITY),
    ];
    let balls = [ball(1, 0.03), ball(0, -0.03)];
    let mut plan = LayerPlan::default();
    plan_layers(ReflectionQuality::BallsOnly, 0.3, &draws, &balls, &mut plan);
    assert!(plan.traced);
    assert_eq!(plan.draw_layers, [1, 0, NO_PROBE]);
    assert_eq!(plan.jobs.len(), 2);
    assert_eq!(plan.jobs[0].layer, 0);
    assert!(matches!(
        plan.jobs[0].kind,
        RayJobKind::BallCentre { radius, .. } if radius == 0.0135
    ));
    assert_eq!(plan.jobs[1].layer, 1);
    assert!(matches!(plan.jobs[1].kind, RayJobKind::BallView { .. }));
    assert!(plan.jobs.iter().all(|j| !j.half_res));
}

#[test]
fn plan_all_rough_uses_probes() {
    let draws = [
        ball_draw(MaterialKind::ChromeSteel, 0.31),
        ball_draw(MaterialKind::ChromeSteel, 0.9),
        playfield(0.5, IDENTITY),
    ];
    let mut plan = LayerPlan::default();
    for q in [
        ReflectionQuality::BallsOnly,
        ReflectionQuality::BallsAndClearCoat,
    ] {
        plan_layers(q, 0.3, &draws, &[ball(0, 0.0), ball(1, 0.1)], &mut plan);
        assert!(!plan.traced, "{q}");
        assert!(
            plan.jobs
                .iter()
                .all(|j| matches!(j.kind, RayJobKind::BallCentre { .. }))
        );
    }
}

#[test]
fn plan_clear_coat() {
    let lifted = scale_translation(1.0, [0.0, 0.0, 0.0005]);
    let draws = [
        ball_draw(MaterialKind::ChromeSteel, 0.06),
        playfield(0.06, IDENTITY),
        // Same plane, 0.5 mm up: shares the map.
        playfield(0.06, lifted),
        // 5 cm up: a different plane.
        playfield(0.06, scale_translation(1.0, [0.0, 0.0, 0.05])),
        // Too rough, transparent, unregistered: environment.
        playfield(0.6, IDENTITY),
        PlanDraw {
            transparent: true,
            ..playfield(0.06, IDENTITY)
        },
        PlanDraw {
            mesh_top: None,
            ..playfield(0.06, IDENTITY)
        },
        // No clear coat.
        PlanDraw {
            material: MaterialParams::DEFAULT,
            ..playfield(0.06, IDENTITY)
        },
    ];
    let mut plan = LayerPlan::default();
    plan_layers(
        ReflectionQuality::BallsAndClearCoat,
        0.3,
        &draws,
        &[ball(0, 0.0)],
        &mut plan,
    );
    let c = CLEARCOAT_LAYER;
    let n = NO_PROBE;
    assert_eq!(plan.draw_layers, [0, c, c, n, n, n, n, n]);
    let last = plan.jobs.last().unwrap();
    assert_eq!(last.layer, CLEARCOAT_LAYER);
    assert!(last.half_res);
    assert_eq!(
        last.kind,
        RayJobKind::Plane {
            point: [0.0; 3],
            normal: [0.0, 0.0, 1.0]
        }
    );
    // Balls only: the playfield keeps the environment.
    plan_layers(
        ReflectionQuality::BallsOnly,
        0.3,
        &draws,
        &[ball(0, 0.0)],
        &mut plan,
    );
    assert_eq!(plan.draw_layers[1], NO_PROBE);
    // A rough ball and a smooth clear coat still trace.
    let draws2 = [ball_draw(MaterialKind::ChromeSteel, 0.8), draws[1]];
    plan_layers(
        ReflectionQuality::BallsAndClearCoat,
        0.3,
        &draws2,
        &[ball(0, 0.0)],
        &mut plan,
    );
    assert!(plan.traced);
    assert_eq!(plan.draw_layers, [0, CLEARCOAT_LAYER]);
}

#[test]
fn plan_skips_bad_balls_and_caps_layers() {
    let draws: Vec<PlanDraw> = (0..MAX_PROBES + 3)
        .map(|_| ball_draw(MaterialKind::ChromeSteel, 0.06))
        .collect();
    let mut balls: Vec<ReflectiveBall> = (0..draws.len()).map(|i| ball(i, i as f32)).collect();
    balls[1].draw = 999;
    balls[2].position[0] = f32::NAN;
    balls[3].radius = f32::INFINITY;
    let mut plan = LayerPlan::default();
    plan_layers(ReflectionQuality::BallsOnly, 0.3, &draws, &balls, &mut plan);
    assert_eq!(plan.jobs.len(), MAX_PROBES - 2);
    assert_eq!(plan.draw_layers[1], NO_PROBE);
    assert_eq!(plan.draw_layers[2], NO_PROBE);
    assert_eq!(plan.draw_layers[3], 3);
    assert!(matches!(
        plan.jobs[1].kind,
        RayJobKind::BallView { radius, .. } if radius == 0.0
    ));
    assert!(
        plan.draw_layers[MAX_PROBES..]
            .iter()
            .all(|&l| l == NO_PROBE)
    );
    assert!(plan.jobs.iter().all(|j| j.layer < MAX_PROBES as u32));
}

proptest! {
    /// Every planned layer is valid and unique, every draw maps to a layer
    /// that is traced or to the environment, and `traced` matches.
    #[test]
    fn plan_invariants(
        rough in prop::collection::vec(0.0f32..1.0, 0..20),
        cc in prop::collection::vec(0.0f32..1.0, 0..4),
        ball_draws in prop::collection::vec(0usize..30, 0..20),
        cutoff in 0.0f32..1.0,
        q in 0usize..3,
    ) {
        let mut draws: Vec<PlanDraw> = rough
            .iter()
            .map(|&r| ball_draw(MaterialKind::ChromeSteel, r))
            .collect();
        draws.extend(cc.iter().map(|&r| playfield(r, IDENTITY)));
        let balls: Vec<ReflectiveBall> = ball_draws
            .iter()
            .enumerate()
            .map(|(i, &d)| ball(d, i as f32 * 0.1))
            .collect();
        let quality = ReflectionQuality::ALL[q];
        let mut plan = LayerPlan::default();
        plan_layers(quality, cutoff, &draws, &balls, &mut plan);
        prop_assert_eq!(plan.draw_layers.len(), draws.len());
        let mut layers: Vec<u32> = plan.jobs.iter().map(|j| j.layer).collect();
        layers.dedup();
        prop_assert_eq!(layers.len(), plan.jobs.len());
        prop_assert!(plan.jobs.len() <= RAY_ATLAS_LAYERS as usize);
        for &l in &plan.draw_layers {
            prop_assert!(l == NO_PROBE || plan.jobs.iter().any(|j| j.layer == l));
        }
        let any_ray = plan.jobs.iter().any(|j| !matches!(j.kind, RayJobKind::BallCentre { .. }));
        prop_assert_eq!(plan.traced, any_ray);
        if quality == ReflectionQuality::Off {
            prop_assert!(plan.jobs.is_empty());
        }
    }
}

// ---------------------------------------------------------------------
// Geometry and instances
// ---------------------------------------------------------------------

#[test]
fn tlas_transform_is_row_major() {
    let m = scale_translation(2.0, [1.0, 2.0, 3.0]);
    assert_eq!(
        tlas_transform(&m),
        [2.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 2.0, 0.0, 0.0, 2.0, 3.0]
    );
    let mut r = IDENTITY;
    r[0][1] = 5.0; // column 0, row 1
    assert_eq!(tlas_transform(&r)[4], 5.0);
}

#[test]
fn clear_coat_plane_follows_the_model() {
    let (p, n) = clearcoat_plane(&scale_translation(2.0, [0.0, 0.0, 1.0]), 0.5).unwrap();
    assert_eq!(p, [0.0, 0.0, 2.0]);
    assert_eq!(n, [0.0, 0.0, 1.0]);
    // A model flipping z flips the normal.
    let mut flip = IDENTITY;
    flip[2][2] = -1.0;
    let (_, n) = clearcoat_plane(&flip, 0.0).unwrap();
    assert_eq!(n, [0.0, 0.0, -1.0]);
    let mut nan = IDENTITY;
    nan[3][0] = f32::NAN;
    assert!(clearcoat_plane(&nan, 0.0).is_none());
    let mut inf = IDENTITY;
    inf[2][2] = f32::INFINITY;
    assert!(clearcoat_plane(&inf, 0.0).is_none());
}

#[test]
fn geometry_pool_appends_meshes() {
    let mut pool = GeometryPool::default();
    let quad = MeshGeometry::quad(1.0);
    let a = pool.add(&quad).unwrap();
    assert_eq!(
        a,
        PoolRange {
            first_vertex: 0,
            first_index: 0,
            triangles: 2
        }
    );
    let mut no_normals = MeshGeometry::uv_sphere(1.0, 6, 4);
    no_normals.normals.truncate(1);
    no_normals.normals[0] = [f32::NAN; 3];
    let b = pool.add(&no_normals).unwrap();
    assert_eq!(b.first_vertex, 4);
    assert_eq!(b.first_index, 6);
    assert_eq!(pool.vertices.len(), 2 * (4 + no_normals.positions.len()));
    assert_eq!(pool.vertices[1], [0.0, 0.0, 1.0, 0.0]);
    assert_eq!(pool.vertices[9], [0.0; 4]);
    assert_eq!(pool.vertices[8][3], 1.0);
    assert_eq!(mesh_top(&quad), Some(0.0));
    assert_eq!(mesh_top(&MeshGeometry::default()), None);
}

#[test]
fn invalid_meshes_are_rejected() {
    let mut m = MeshGeometry::quad(1.0);
    m.indices.push(0);
    assert!(validate_mesh(&m).is_err());
    let mut m = MeshGeometry::quad(1.0);
    m.indices[0] = 4;
    assert!(validate_mesh(&m).unwrap_err().contains("out of range"));
    let mut m = MeshGeometry::quad(1.0);
    m.positions[0][1] = f32::INFINITY;
    assert!(validate_mesh(&m).is_err());
    assert!(validate_mesh(&MeshGeometry::default()).is_err());
    let mut pool = GeometryPool::default();
    assert!(pool.add(&MeshGeometry::default()).is_err());
    assert!(pool.vertices.is_empty());
}

proptest! {
    /// Arbitrary meshes never panic the validator or the pool, and an
    /// accepted mesh's indices stay in range.
    #[test]
    fn pool_survives_random_meshes(
        pos in prop::collection::vec(prop::array::uniform3(prop::num::f32::ANY), 0..12),
        idx in prop::collection::vec(0u32..16, 0..24),
        normals in 0usize..12,
    ) {
        let mesh = MeshGeometry {
            normals: vec![[0.0, 0.0, 1.0]; normals],
            positions: pos,
            indices: idx,
        };
        let mut pool = GeometryPool::default();
        if let Ok(r) = pool.add(&mesh) {
            prop_assert_eq!(r.triangles as usize * 3, mesh.indices.len());
            prop_assert!(pool.indices.iter().all(|&i| (i as usize) < mesh.positions.len()));
            prop_assert_eq!(pool.vertices.len(), mesh.positions.len() * 2);
        } else {
            prop_assert!(pool.vertices.is_empty());
        }
    }
}

#[test]
fn instance_records_are_sanitised() {
    let range = PoolRange {
        first_vertex: 7,
        first_index: 9,
        triangles: 3,
    };
    let chrome = instance_record(&MaterialKind::ChromeSteel.params(), 0.0, range);
    assert_eq!(chrome.emissive_metallic[3], 1.0);
    assert_eq!(chrome.surface[0], 0.06);
    assert_eq!(chrome.geometry, [9, 7, 3, 0]);
    let wood = instance_record(&MaterialKind::PlayfieldWood.params(), 0.0, range);
    assert_eq!(wood.coat, [1.0, 0.06, 0.0, 0.0]);
    let glass = instance_record(&MaterialKind::ClearAcrylic.params(), 0.0, range);
    assert_eq!(glass.coat[2], 0.98);
    let insert = MaterialKind::LightInsert.params();
    assert_eq!(instance_record(&insert, 0.5, range).surface[3], 2.0);
    assert_eq!(instance_record(&insert, 7.0, range).surface[3], 4.0);
    assert_eq!(instance_record(&insert, f32::NAN, range).surface[3], 0.0);
    let bad = MaterialParams {
        base_color: [f32::NAN, -1.0, f32::INFINITY, 1.0],
        emissive: [f32::NAN, 2.0, -3.0],
        metallic: 9.0,
        roughness: f32::NAN,
        clearcoat: 3.0,
        subsurface: f32::NEG_INFINITY,
        ..MaterialParams::DEFAULT
    };
    let r = instance_record(&bad, 1.0, range);
    assert_eq!(r.base_color, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(r.emissive_metallic, [0.0, 2.0, 0.0, 1.0]);
    assert_eq!(r.surface[0], 0.0);
    assert_eq!(r.coat, [1.0, 0.1, 0.0, 0.0]);
}

// ---------------------------------------------------------------------
// WGSL layout
// ---------------------------------------------------------------------

fn trace_module() -> naga::Module {
    naga::front::wgsl::parse_str(TRACE_SOURCE).expect("trace WGSL parses")
}

fn struct_size(module: &naga::Module, name: &str) -> u32 {
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).unwrap();
    let (h, _) = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no WGSL struct {name}"));
    layouter[h].size
}

#[test]
fn wgsl_layouts_match_rust() {
    let m = trace_module();
    assert_eq!(
        struct_size(&m, "TraceParams") as usize,
        source::TRACE_PARAMS_SIZE
    );
    assert_eq!(
        struct_size(&m, "TraceInstance") as usize,
        core::mem::size_of::<InstanceRecord>()
    );
    assert!(TRACE_SOURCE.starts_with("enable wgpu_ray_query;"));
    assert!(TRACE_SOURCE.contains(&format!("TRACE_MAX_JOBS: u32 = {RAY_ATLAS_LAYERS}u")));
    assert!(TRACE_SOURCE.contains(&format!(
        "TRACE_MAX_LIGHTS: u32 = {}u",
        crate::pbr::MAX_LIGHTS
    )));
    assert!(TRACE_SOURCE.contains(&format!("array<TraceJob, {RAY_ATLAS_LAYERS}>")));
    assert!(TRACE_SOURCE.contains(&format!("array<TraceLight, {}>", crate::pbr::MAX_LIGHTS)));
    assert_eq!(shader_sources()[0].1, TRACE_SOURCE);
}

#[test]
fn survey_constants() {
    assert_eq!(WGPU_VERSION, "31.0.0");
    assert_eq!(RAY_QUERY_FEATURE, wgpu::Features::EXPERIMENTAL_RAY_QUERY);
    let c = RayQueryConfig::default();
    assert_eq!(c.probes, crate::reflections::ProbeConfig::default());
    assert!(c.max_distance > 1.0 && c.origin_offset > 0.0 && c.plane_offset > 0.0);
}

// ---------------------------------------------------------------------
// Trace uniform: tune
// ---------------------------------------------------------------------

#[test]
fn trace_tune_carries_the_roughness_cutoff_in_w() {
    let d = RayQueryConfig::default();
    let t = source::trace_tune(&d);
    assert_eq!(t, [d.max_distance, d.origin_offset, d.plane_offset, 0.3]);
    for c in [0.0, 0.2, 0.5, 1.0] {
        let cfg = RayQueryConfig {
            ray_roughness_cutoff: c,
            ..d
        };
        assert_eq!(source::trace_tune(&cfg)[3].to_bits(), c.to_bits());
    }
    // NaN passes through (the shader's `<=` is then false: never traces).
    let nan = RayQueryConfig {
        ray_roughness_cutoff: f32::NAN,
        ..d
    };
    assert!(source::trace_tune(&nan)[3].is_nan());
    // The shader reads the cutoff from tune.w.
    assert!(TRACE_SOURCE.contains("let cutoff = params.tune.w;"));
}

proptest! {
    #[test]
    fn trace_tune_w_roundtrips_any_cutoff(c in -1.0f32..2.0) {
        let cfg = RayQueryConfig { ray_roughness_cutoff: c, ..RayQueryConfig::default() };
        prop_assert_eq!(source::trace_tune(&cfg)[3].to_bits(), c.to_bits());
    }
}

// ---------------------------------------------------------------------
// Ray-atlas map resolution and supersampling (visual-checklist fix)
// ---------------------------------------------------------------------

#[test]
fn config_defaults_for_map_resolution_and_supersampling() {
    let c = RayQueryConfig::default();
    assert_eq!(c.map_resolution, DEFAULT_MAP_RESOLUTION);
    assert_eq!(c.clearcoat_block, DEFAULT_CLEARCOAT_BLOCK);
    assert_eq!(c.supersample, DEFAULT_SUPERSAMPLE);
    assert_eq!(c.ray_roughness_cutoff, 0.3);
    assert!(c.map_resolution > crate::reflections::PROBE_RESOLUTION);
    assert_eq!(validate_config(&c, 8192), Ok(()));
    // Atlas memory budget: at most 80 MB.
    assert!(ray_atlas_bytes(c.map_resolution) <= 80_000_000);
    assert_eq!(ray_atlas_bytes(512), 17 * 512 * 512 * 8);
}

#[test]
fn config_validation_rejects_unusable_values_with_a_reason() {
    let ok = RayQueryConfig::default();
    let with_n = |n: u32| RayQueryConfig {
        map_resolution: n,
        ..ok
    };
    for n in [1, 2, 4, 8, 16, 24, 128, 520, 640, 768, 1024, 2048] {
        assert_eq!(validate_config(&with_n(n), 2048), Ok(()), "{n}");
    }
    for n in [0, 3, 12, 100, 129, 1001] {
        let e = validate_config(&with_n(n), 8192).unwrap_err();
        assert!(
            e.contains("map_resolution") && e.contains(&n.to_string()),
            "{e}"
        );
    }
    let e = validate_config(&with_n(4096), 2048).unwrap_err();
    assert!(
        e.contains("max_texture_dimension_2d") && e.contains("2048"),
        "{e}"
    );
    for b in [0, 3, 4] {
        let e = validate_config(
            &RayQueryConfig {
                clearcoat_block: b,
                ..ok
            },
            8192,
        )
        .unwrap_err();
        assert!(e.contains("clearcoat_block"), "{e}");
    }
    for s in [0, 2, 3, 8, 16] {
        let e = validate_config(
            &RayQueryConfig {
                supersample: s,
                ..ok
            },
            8192,
        )
        .unwrap_err();
        assert!(e.contains("supersample"), "{e}");
    }
    // The first 5.4 atlas is still a valid configuration.
    let old = RayQueryConfig {
        map_resolution: 128,
        clearcoat_block: 2,
        supersample: 1,
        ..ok
    };
    assert_eq!(validate_config(&old, 2048), Ok(()));
    let err = RayQueryError::InvalidConfig("map_resolution 3".into());
    assert_eq!(err.reason(), FallbackReason::RuntimeError);
    assert!(err.to_string().contains("map_resolution 3"));
}

#[test]
fn trace_counts_and_cell_block_follow_the_config() {
    let c = RayQueryConfig {
        map_resolution: 256,
        clearcoat_block: 2,
        supersample: 4,
        ..RayQueryConfig::default()
    };
    assert_eq!(source::trace_counts(&c, 3, 5), [3, 256, 5, 4]);
    assert_eq!(source::cell_block(&c, true), 2);
    assert_eq!(source::cell_block(&c, false), 1);
    let d = RayQueryConfig::default();
    assert_eq!(source::cell_block(&d, true), d.clearcoat_block);
    assert_eq!(
        source::trace_counts(&d, 0, 1),
        [0, d.map_resolution, 1, d.supersample]
    );
    // The shader reads the map side from counts.y and the rays per cell
    // from counts.w.
    assert!(TRACE_SOURCE.contains("let size = max(params.counts.y, 1u);"));
    assert!(TRACE_SOURCE.contains("if (params.counts.w >= 4u) {"));
}

#[test]
fn supersample_offsets_match_the_wgsl_table() {
    assert_eq!(supersample_offsets(1), Some(&[[0.5f32, 0.5]][..]));
    let grid = supersample_offsets(4).unwrap();
    let body = TRACE_SOURCE
        .split("const SS_ROTATED_GRID")
        .nth(1)
        .and_then(|t| t.split(");\n").next())
        .expect("SS_ROTATED_GRID in trace.wgsl");
    let wgsl: Vec<[f32; 2]> = body
        .split("vec2<f32>(")
        .skip(1) // the declaration
        .map(|v| {
            let v = v.split(')').next().unwrap();
            let mut it = v.split(',').map(|x| x.trim().parse::<f32>().unwrap());
            [it.next().unwrap(), it.next().unwrap()]
        })
        .collect();
    assert_eq!(wgsl, grid);
}

proptest! {
    /// Every offset table: inside the cell, centred on it (no shift of the
    /// edge position), and for more than one ray each sample on its own
    /// row and column (a rotated grid: n distinct coverage levels per axis).
    #[test]
    fn supersample_offsets_are_inside_centred_and_rotated(samples in 0u32..32) {
        match supersample_offsets(samples) {
            None => prop_assert!(!matches!(samples, 1 | 4)),
            Some(t) => {
                prop_assert_eq!(t.len() as u32, samples);
                for axis in 0..2 {
                    let mut v: Vec<f32> = t.iter().map(|o| o[axis]).collect();
                    prop_assert!(v.iter().all(|&x| x > 0.0 && x < 1.0));
                    let mean = v.iter().sum::<f32>() / v.len() as f32;
                    prop_assert!((mean - 0.5).abs() < 1e-6);
                    v.sort_by(f32::total_cmp);
                    v.dedup();
                    prop_assert_eq!(v.len(), t.len());
                }
            }
        }
    }

    /// `validate_config` accepts exactly the nonzero powers of two and
    /// multiples of 8 up to the device limit (block and rays valid).
    #[test]
    fn map_resolution_validation_is_exact(n in 0u32..20_000, max in 1u32..16_384) {
        let cfg = RayQueryConfig { map_resolution: n, ..RayQueryConfig::default() };
        let want = n > 0 && (n.is_power_of_two() || n.is_multiple_of(8)) && n <= max;
        prop_assert_eq!(validate_config(&cfg, max).is_ok(), want);
    }

    /// Any block and ray count: valid exactly for {1, 2} x {1, 4}.
    #[test]
    fn block_and_ray_count_validation_is_exact(b in 0u32..8, s in 0u32..8) {
        let cfg = RayQueryConfig { clearcoat_block: b, supersample: s, ..RayQueryConfig::default() };
        let want = matches!(b, 1 | 2) && matches!(s, 1 | 4);
        prop_assert_eq!(validate_config(&cfg, 8192).is_ok(), want);
    }
}

// ---------------------------------------------------------------------
// Device loss (CodeRabbit PR #22 finding 3)
// ---------------------------------------------------------------------

use super::source::{FrameOutcome, frame_outcome};
use crate::gpu::{LossFlag, device_lost_reason};

/// SPEC §4 Subphase 5.4 item 4: the loss state keeps the first reason, and
/// a reader that sees the flag sees a reason.
#[test]
fn loss_flag_starts_clear_and_keeps_the_first_reason() {
    let f = LossFlag::default();
    assert!(!f.is_set());
    assert_eq!(f.reason(), "");
    assert_eq!(f.lost_reason(), None);
    f.set("Unknown: driver reset");
    f.set("Destroyed");
    assert!(f.is_set());
    assert_eq!(f.reason(), "Unknown: driver reset");
    assert_eq!(f.lost_reason().as_deref(), Some("Unknown: driver reset"));
}

#[test]
fn loss_flag_is_shared_with_a_callback_on_another_thread() {
    // The device-lost callback runs on a wgpu thread and owns an Arc.
    let flag = std::sync::Arc::new(LossFlag::default());
    let cb_flag = std::sync::Arc::clone(&flag);
    let callback = move |r: wgpu::DeviceLostReason, m: String| {
        cb_flag.set(&device_lost_reason(r, &m));
    };
    fn assert_send<T: Send + 'static>(_: &T) {}
    assert_send(&callback);
    std::thread::spawn(move || callback(wgpu::DeviceLostReason::Unknown, "gone".into()))
        .join()
        .unwrap();
    assert!(flag.is_set());
    assert_eq!(flag.reason(), "Unknown: gone");
}

#[test]
fn device_lost_reason_text() {
    assert_eq!(
        device_lost_reason(wgpu::DeviceLostReason::Destroyed, ""),
        "Destroyed"
    );
    assert_eq!(
        device_lost_reason(wgpu::DeviceLostReason::Unknown, "VK_ERROR_DEVICE_LOST"),
        "Unknown: VK_ERROR_DEVICE_LOST"
    );
}

#[test]
fn frame_outcome_lost_wins_over_the_trace_result() {
    let ok: Result<u32, String> = Ok(3);
    let err: Result<u32, String> = Err("validation".into());
    assert_eq!(frame_outcome(false, &ok), FrameOutcome::Continue);
    assert_eq!(frame_outcome(false, &err), FrameOutcome::FallBackToProbes);
    // wgpu drops errors raised on a lost device, so a trace may "succeed".
    assert_eq!(frame_outcome(true, &ok), FrameOutcome::Lost);
    assert_eq!(frame_outcome(true, &err), FrameOutcome::Lost);
}

proptest! {
    #[test]
    fn frame_outcome_touches_probes_only_on_a_live_device(
        lost in any::<bool>(),
        trace_ok in any::<bool>(),
        jobs in any::<u32>(),
    ) {
        let trace: Result<u32, ()> = if trace_ok { Ok(jobs) } else { Err(()) };
        let out = frame_outcome(lost, &trace);
        prop_assert_eq!(out == FrameOutcome::Lost, lost);
        prop_assert_eq!(out == FrameOutcome::Continue, !lost && trace_ok);
        prop_assert_eq!(out == FrameOutcome::FallBackToProbes, !lost && !trace_ok);
    }
}

// ---------------------------------------------------------------------
// #133 (KP-052): one device request path, device-loss state
// ---------------------------------------------------------------------

use crate::gpu::{GpuError, device_features, device_request};

/// SPEC §4 Subphase 5.4 item 4: the loss variant carries the reason only.
#[test]
fn device_lost_error_display() {
    let e = GpuError::DeviceLost("Destroyed".into());
    assert_eq!(e.to_string(), "GPU device lost: Destroyed");
    let _: &dyn std::error::Error = &e;
}

/// Timestamp-query bits [`device_features`] adds when offered.
const TS: wgpu::Features =
    wgpu::Features::TIMESTAMP_QUERY.union(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);

/// SPEC §4 Subphase 5.4 item 4, §4 Subphase 1.4: the requested features are
/// `(wanted | timestamps) & adapter`; ray queries only when wanted and
/// offered, timestamps only when offered.
#[test]
fn device_features_spot_checks() {
    use wgpu::Features as F;
    let rq = F::EXPERIMENTAL_RAY_QUERY;
    assert_eq!(device_features(F::empty(), F::empty()), F::empty());
    assert_eq!(device_features(F::empty(), rq | TS), F::empty());
    assert_eq!(device_features(TS, F::empty()), TS);
    assert_eq!(
        device_features(F::TIMESTAMP_QUERY, F::empty()),
        F::TIMESTAMP_QUERY
    );
    assert_eq!(
        device_features(TS | rq, F::empty()),
        TS,
        "ray query not wanted"
    );
    assert_eq!(device_features(TS | rq, rq), TS | rq);
    assert_eq!(device_features(rq, rq), rq, "no timestamps offered");
    assert_eq!(
        device_features(F::DEPTH_CLIP_CONTROL, F::DEPTH_CLIP_CONTROL | rq),
        F::DEPTH_CLIP_CONTROL
    );
}

/// SPEC §4 Subphase 5.4 item 4 (unit test "headless and windowed contexts
/// request features through the same path"): `with_instance` and
/// `new_headless_with_features` both build through [`device_request`],
/// whose result depends only on the adapter and `wanted`: no ray query →
/// no experimental opt-in and plain limits; ray query wanted and offered →
/// the opt-in and the adapter's acceleration-structure limits.
#[test]
fn device_request_is_shared_and_depends_only_on_adapter_and_wanted() {
    use wgpu::Features as F;
    let mut adapter_limits = wgpu::Limits::downlevel_defaults();
    adapter_limits.max_texture_dimension_2d = 16384;
    adapter_limits.max_blas_geometry_count = 1 << 20;
    adapter_limits.max_tlas_instance_count = 1 << 16;
    let plain = wgpu::Limits::downlevel_defaults().using_resolution(adapter_limits.clone());
    let offered = TS | F::EXPERIMENTAL_RAY_QUERY;

    // What `with_instance` (wanted = empty) asks for.
    let windowed = device_request(offered, &adapter_limits, F::empty());
    assert_eq!(windowed.features, TS);
    assert_eq!(windowed.limits, plain);
    assert!(!windowed.experimental);
    // `new_headless_with_features(.., empty)` asks for exactly the same.
    assert_eq!(
        windowed,
        device_request(offered, &adapter_limits, F::empty())
    );

    // Ray queries wanted and offered: opt-in plus acceleration limits.
    let rq = device_request(offered, &adapter_limits, F::EXPERIMENTAL_RAY_QUERY);
    assert_eq!(rq.features, offered);
    assert!(rq.experimental);
    assert_eq!(
        rq.limits,
        plain
            .clone()
            .using_acceleration_structure_values(adapter_limits.clone())
    );
    assert_eq!(rq.limits.max_tlas_instance_count, 1 << 16);

    // Wanted but not offered: silently left out, no opt-in.
    let absent = device_request(TS, &adapter_limits, F::EXPERIMENTAL_RAY_QUERY);
    assert_eq!(absent.features, TS);
    assert!(!absent.experimental);
    assert_eq!(absent.limits, plain);
}

/// SPEC §4 Subphase 5.4 item 4: the loss reason text of a device-lost
/// callback, and the loss state set from another thread (the callback runs
/// on a wgpu thread) is seen with its reason.
#[test]
fn loss_flag_set_from_another_thread_is_seen_with_its_reason() {
    assert_eq!(
        device_lost_reason(wgpu::DeviceLostReason::Destroyed, ""),
        "Destroyed"
    );
    let flag = std::sync::Arc::new(LossFlag::default());
    assert!(!flag.is_set());
    assert_eq!(flag.lost_reason(), None);
    let cb = std::sync::Arc::clone(&flag);
    std::thread::spawn(move || {
        cb.set(&device_lost_reason(
            wgpu::DeviceLostReason::Unknown,
            "reset",
        ));
    })
    .join()
    .unwrap();
    assert!(flag.is_set());
    assert_eq!(flag.lost_reason().as_deref(), Some("Unknown: reset"));
    flag.set("Destroyed");
    assert_eq!(flag.reason(), "Unknown: reset", "the first reason wins");
}

/// Many threads race to report a loss: exactly one reason is kept, and it
/// is one of theirs; every reader that sees the flag sees that reason.
#[test]
fn loss_flag_first_reason_wins_under_contention() {
    let flag = std::sync::Arc::new(LossFlag::default());
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let f = std::sync::Arc::clone(&flag);
            std::thread::spawn(move || {
                f.set(&format!("reason {i}"));
                f.lost_reason().expect("flag set after the reason")
            })
        })
        .collect();
    let seen: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let kept = flag.lost_reason().unwrap();
    assert!(kept.starts_with("reason "));
    assert!(seen.iter().all(|r| *r == kept), "{seen:?} vs {kept}");
}

/// Feature bits the property test draws from (both timestamp bits, ray
/// queries, other experimental and plain native features).
const FEATURE_POOL: [wgpu::Features; 12] = [
    wgpu::Features::TIMESTAMP_QUERY,
    wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
    wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES,
    wgpu::Features::EXPERIMENTAL_RAY_QUERY,
    wgpu::Features::EXPERIMENTAL_MESH_SHADER,
    wgpu::Features::DEPTH_CLIP_CONTROL,
    wgpu::Features::TEXTURE_COMPRESSION_BC,
    wgpu::Features::SHADER_F16,
    wgpu::Features::IMMEDIATES,
    wgpu::Features::POLYGON_MODE_LINE,
    wgpu::Features::MULTI_DRAW_INDIRECT_COUNT,
    wgpu::Features::FLOAT32_FILTERABLE,
];

/// The union of the [`FEATURE_POOL`] entries whose bit is set in `mask`.
fn features_of(mask: u32) -> wgpu::Features {
    FEATURE_POOL
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .fold(wgpu::Features::empty(), |acc, (_, f)| acc | *f)
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]
    /// SPEC §4 Subphase 5.4 item 4: for arbitrary feature bit sets the
    /// request never exceeds the adapter, keeps every wanted feature the
    /// adapter has, adds only timestamp queries beyond `wanted`, and is
    /// idempotent.
    #[test]
    fn device_features_is_bounded_by_the_adapter(a in 0u32..(1 << FEATURE_POOL.len()), w in 0u32..(1 << FEATURE_POOL.len())) {
        let adapter = features_of(a);
        let wanted = features_of(w);
        let got = device_features(adapter, wanted);
        proptest::prop_assert!(adapter.contains(got));
        proptest::prop_assert!(got.contains(wanted & adapter));
        proptest::prop_assert!((wanted | TS).contains(got));
        proptest::prop_assert_eq!(got & TS, adapter & TS);
        proptest::prop_assert_eq!(device_features(adapter, got), got);
        proptest::prop_assert_eq!(device_features(got, wanted), got);
    }
}

/// gpu-tests, non-destructive on the shared lib context: a live context is
/// not lost, and its device enabled exactly [`device_features`] plus
/// wgpu 31's implicit core level if offered (the `with_instance` path).
#[cfg(feature = "gpu-tests")]
#[test]
fn live_context_is_not_lost_and_enables_the_requested_features() {
    let Some(ctx) = crate::gpu::shared_context_for_tests("device_loss_live_context") else {
        return;
    };
    assert!(!ctx.device_lost());
    assert_eq!(ctx.device_lost_reason(), None);
    assert!(!crate::raytrace::RayCapability::device_lost(ctx));
    let adapter = ctx.adapter().features();
    assert_eq!(
        ctx.device().features(),
        device_features(adapter, wgpu::Features::empty())
            | (adapter & wgpu::Features::CORE_FEATURES_AND_LIMITS)
    );
}
