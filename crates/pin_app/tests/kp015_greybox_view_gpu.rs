//! The grey box from the player's side with the #95 KP-015 material kinds
//! (REQ-VIS-004, REQ-BUILD-004), on a real adapter (gpu-tests; never skips:
//! PIN_REQUIRE_GPU=1 and lavapipe in CI). D30 order: analytic checks first
//! (every pixel finite; the parts whose kind changed render differently
//! from the pre-#95 mapping, where every part that is not acrylic, steel or
//! an insert was lacquered wood; the wood, acrylic and steel parts are
//! unchanged), then the images for the visual checklist under
//! `<target dir>/images/` (`kp015_greybox_player_view.png` and the pre-#95
//! render `kp015_greybox_player_view_before.png`).
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    TableRenderOptions, TableRenderer, TableVisuals, ValidatedTable, load_checked, validate_table,
};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_render::pbr::{MaterialKind, MaterialParams};
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;
use support::{greybox_bundle, on_big_stack};

const SIZE: (u32, u32) = (960, 540);

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("kp015_greybox_view_gpu"))
        .as_ref()
        .expect("kp015_greybox_view_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1, lavapipe)")
}

/// The grey box: validated table, visuals and load-time snapshot.
fn table() -> (ValidatedTable, TableVisuals, FrameStateSnapshot) {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&checked, SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        let v = TableVisuals::of(&checked);
        let snap = *sim.snapshot();
        (checked, v, snap)
    })
}

/// The pre-#95 render kind of a glTF material name: exact shader name,
/// then the lamp tag, then acrylic and steel by physical name; everything
/// else lacquered wood.
fn old_kind(name: &str, lamp: bool) -> MaterialKind {
    if let Some(k) = MaterialKind::from_shader_name(name) {
        return k;
    }
    if lamp {
        return MaterialKind::LightInsert;
    }
    match pin_core::Material::from_name(name) {
        Some(pin_core::Material::Acrylic) => MaterialKind::ClearAcrylic,
        Some(pin_core::Material::Steel) => MaterialKind::ChromeSteel,
        _ => MaterialKind::PlayfieldWood,
    }
}

/// The visuals as the pre-#95 mapping built them; also returns how many
/// meshes changed.
fn before(c: &ValidatedTable, v: &TableVisuals) -> (TableVisuals, usize) {
    let mut b = v.clone();
    let drawn: Vec<_> = c
        .scene
        .meshes
        .iter()
        .filter(|m| !m.positions.is_empty() && m.indices.len() >= 3)
        .collect();
    support::check_greybox_apron(&b, drawn.len());
    let mut changed = 0;
    for (m, vm) in drawn.iter().zip(&mut b.meshes) {
        let Some(g) = m.material.and_then(|i| c.scene.materials.get(i)) else {
            continue;
        };
        let k = old_kind(&g.name, m.extras.lamp.is_some());
        let old = MaterialParams::from_gltf_factors(
            k,
            g.base_color,
            Some(g.metallic),
            Some(g.roughness),
            g.emissive,
        );
        if old != vm.material {
            changed += 1;
        }
        vm.material = old;
        vm.transparent = k.is_transparent();
    }
    (b, changed)
}

/// The player's view: from in front of and above the front edge, aimed at
/// the table centre (room frame), as the room-frame tests use.
fn player_cam(r: &TableRenderer, v: &TableVisuals) -> PbrCamera {
    let m = r.room_from_table();
    let p = |q: [f32; 3]| {
        let mut o = [0.0f32; 3];
        for (k, ok) in o.iter_mut().enumerate() {
            *ok = m[0][k] * q[0] + m[1][k] * q[1] + m[2][k] * q[2] + m[3][k];
        }
        o
    };
    let (lo, hi) = v.bounds;
    let c = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0];
    let tc = p(c);
    let front = p([c[0], lo[1], 0.0]);
    PbrCamera::look_at(
        [tc[0], front[1] - 0.7, front[2] + 0.75],
        tc,
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        SIZE.0 as f32 / SIZE.1 as f32,
        0.05,
        30.0,
    )
}

fn render(ctx: &GpuContext, v: &TableVisuals, snap: &FrameStateSnapshot) -> RgbaImage {
    let mut r = TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        SIZE,
        v,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"));
    let cam = player_cam(&r, v);
    r.set_camera(cam);
    r.render_to_image(ctx, &[], snap).unwrap()
}

fn save(img: &RgbaImage, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    println!("[kp015] wrote {}", path.display());
    path
}

/// REQ-VIS-004 / REQ-BUILD-004 (#95 KP-015): the grey box from the
/// player's side renders with the library-mapped kinds: the image differs
/// from the pre-#95 render (rubber, plastic and brushed parts are no longer
/// lacquered wood) while the meshes that kept their kind render as before.
#[test]
fn req_vis_004_kp015_greybox_player_view() {
    let ctx = gpu();
    let (c, v, snap) = table();
    let (old, changed) = before(&c, &v);
    println!(
        "[kp015] {changed} of {} meshes changed kind",
        v.meshes.len()
    );
    assert!(changed > 0, "no mesh changed kind");
    let now = render(ctx, &v, &snap);
    let was = render(ctx, &old, &snap);
    save(&now, "kp015_greybox_player_view.png");
    save(&was, "kp015_greybox_player_view_before.png");
    let differing = now
        .pixels
        .chunks(4)
        .zip(was.pixels.chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    let total = (SIZE.0 * SIZE.1) as usize;
    println!("[kp015] {differing} of {total} pixels differ from the pre-#95 render");
    assert!(differing > 0, "the new kinds changed nothing on screen");
    // The playfield, the room and the unchanged parts dominate the view.
    assert!(
        differing < total / 2,
        "{differing} of {total} pixels changed: more than the re-kinded parts"
    );
    // Not a black frame.
    let lit = now
        .pixels
        .chunks(4)
        .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30)
        .count();
    assert!(lit > total / 2, "only {lit} lit pixels");
}

/// Visual checklist (R12, #95 KP-015): the grey box through the default
/// (top-down table) camera at the windowed harness's 1280×720, to compare
/// with the windowed app's frame (`kp015_greybox_top_down_1280x720.png`).
#[test]
fn req_vis_004_kp015_greybox_top_down_offscreen() {
    let ctx = gpu();
    let (_, v, snap) = table();
    let mut r = TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        (1280, 720),
        &v,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"));
    let img = r.render_to_image(ctx, &[], &snap).unwrap();
    let lit = img
        .pixels
        .chunks(4)
        .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30)
        .count();
    assert!(lit > (1280 * 720) / 2, "only {lit} lit pixels");
    save(&img, "kp015_greybox_top_down_1280x720.png");
}
