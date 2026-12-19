//! Contact-hardening soft shadows on wgpu's GL backend. A ball over a white
//! floor under a 45° key light with the focus map's soft detail: on a GL
//! device the forward pipeline builds, the ball's shadow penumbra widens as
//! the ball rises (the blocker search measures the real blocker distance
//! instead of assuming one), and its width at each height matches the
//! primary adapter's within half a pixel plus 10 %.
//!
//! Needs a GL adapter. Without one the test prints a SKIP note, except on
//! Linux with PIN_REQUIRE_GPU=1 (Mesa always provides GL there), where it
//! fails.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, GpuOptions, wgpu};
use pin_render::pbr::math::{IDENTITY, PbrCamera, scale_translation, transform_point};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, KeyLight, MaterialParams, MeshGeometry,
    PbrRenderer, ShadowDetail, ShadowFilter, ShadowSettings, model_view_proj,
};

const W: u32 = 512;
const H: u32 = 512;
const BALL_R: f32 = 0.0135;
const LIGHT_SIZE: f32 = 0.05;
const LIFTS: [f32; 2] = [0.0, 0.045];

fn require_gpu() -> bool {
    std::env::var("PIN_REQUIRE_GPU").as_deref() == Ok("1")
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.07, 0.0, 0.3],
        [0.07, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        40f32.to_radians(),
        1.0,
        0.05,
        2.0,
    )
}

fn project(cam: &PbrCamera, p: [f32; 3]) -> [f32; 2] {
    let m = model_view_proj(cam, &IDENTITY);
    let c = transform_point(&m, p);
    let cw = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    [
        (c[0] / cw + 1.0) * 0.5 * W as f32,
        (1.0 - c[1] / cw) * 0.5 * H as f32,
    ]
}

/// Sub-pixel index where the rising profile first crosses `level`.
fn crossing(profile: &[f32], level: f32) -> f32 {
    for i in 1..profile.len() {
        let (a, b) = (profile[i - 1], profile[i]);
        if a < level && b >= level {
            return i as f32 - 0.5 + (level - a) / (b - a);
        }
    }
    panic!("no crossing of {level} in {profile:?}");
}

/// 10–90 % penumbra widths (pixels) of the ball's shadow for each lift.
fn penumbra_widths(ctx: &GpuContext, label: &str) -> Vec<f32> {
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball = r
        .upload_mesh(&MeshGeometry::uv_sphere(BALL_R, 96, 48))
        .unwrap();
    r.set_key_light(Some(KeyLight {
        direction: [1.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.05, 0.0, 0.0],
        radius: 0.3,
    }));
    r.set_shadow_settings(ShadowSettings {
        enabled: true,
        map_size: 2048,
        filter: ShadowFilter::Pcf5x5,
        contact_shadows: false,
        ..ShadowSettings::OFF
    });
    r.set_shadow_detail(ShadowDetail {
        focus: true,
        soft: true,
        light_size: LIGHT_SIZE,
        transmissive: false,
    });
    r.set_shadow_focus(Some(([-0.25, -0.5, 0.0], [0.3, 0.5, 0.1])));
    let cam = camera();
    let white = MaterialParams::lambert([1.0; 3]);
    let mut widths = Vec::new();
    for lift in LIFTS {
        let hc = BALL_R + lift;
        let draws = [
            DrawItem {
                mesh: floor,
                model: IDENTITY,
                material: white,
                transparent: false,
                emission: 0.0,
                double_sided: true,
            },
            DrawItem {
                mesh: ball,
                model: scale_translation(1.0, [0.0, 0.0, hc]),
                material: white,
                transparent: false,
                emission: 0.0,
                double_sided: true,
            },
        ];
        let frame = FrameDesc {
            camera: &cam,
            lights: &[],
            draws: &draws,
            environment: Environment::BLACK,
            gi: [0.0; 4],
            clear: [0.0, 0.0, 0.0, 1.0],
        };
        let img: HdrImage = r.render_to_image(ctx, &frame).unwrap();
        let lit = lum(img.region_mean(490, 250, 505, 262));
        assert!(lit > 0.5, "[{label}] lit floor {lit}");
        let x = hc + BALL_R / 2f32.sqrt();
        let centre = project(&cam, [x, 0.0, 0.0]);
        let px = centre[0].round() as u32;
        let row0 = centre[1].round() as u32;
        let profile: Vec<f32> = (0..110u32)
            .map(|i| {
                let y = row0 - i;
                (lum(img.at(px, y)) + lum(img.at(px + 1, y))) / (2.0 * lit)
            })
            .collect();
        assert!(
            profile[0] < 0.05,
            "[{label}] umbra at the centre: {}",
            profile[0]
        );
        let width = crossing(&profile, 0.9) - crossing(&profile, 0.1);
        println!("[{label}] lift {lift}: 10-90 {width:.2} px");
        widths.push(width);
    }
    widths
}

fn gl_context() -> Option<GpuContext> {
    let opts = GpuOptions {
        force_fallback_adapter: false,
        backends: wgpu::Backends::GL,
    };
    match GpuContext::new_headless(&opts) {
        Ok(c) => {
            let info = c.adapter_info();
            println!("[gl_soft] GL adapter {} ({:?})", info.name, info.backend);
            Some(c)
        }
        Err(e) => {
            if require_gpu() && cfg!(target_os = "linux") {
                panic!("PIN_REQUIRE_GPU=1 on Linux but no GL adapter: {e}");
            }
            println!("[gl_soft] SKIP: no GL adapter: {e}");
            None
        }
    }
}

#[test]
fn gl_soft_shadow_penumbra_hardens_at_contact_like_the_primary_adapter() {
    let Some(gl) = gl_context() else {
        return;
    };
    let gl_widths = penumbra_widths(&gl, "gl");
    assert!(
        gl_widths[1] > gl_widths[0] + 1.0,
        "GL penumbra must widen with the ball's height: {gl_widths:?}"
    );
    drop(gl);
    let primary = match GpuContext::new_headless(&GpuOptions::from_env()) {
        Ok(c) => c,
        Err(e) => {
            assert!(!require_gpu(), "PIN_REQUIRE_GPU=1 but no GPU context: {e}");
            println!("[gl_soft] SKIP (comparison): no primary adapter: {e}");
            return;
        }
    };
    println!(
        "[gl_soft] primary adapter {} ({:?})",
        primary.adapter_info().name,
        primary.adapter_info().backend
    );
    let widths = penumbra_widths(&primary, "primary");
    for (g, p) in gl_widths.iter().zip(&widths) {
        assert!(
            (g - p).abs() <= 0.5 + 0.1 * p,
            "GL penumbra {gl_widths:?} vs primary {widths:?}"
        );
    }
}
