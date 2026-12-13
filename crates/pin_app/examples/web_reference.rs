//! Emit a raw 640 x 360 RGBA8 D30 reference from a validated table bundle.
//! No display server or SDL window is required.
use pin_app::orchestrator::{TableRenderer, validate_table};
use pin_render::gpu::{GpuContext, GpuOptions};
fn main() -> Result<(), String> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [input, output] = args.as_slice() else {
        return Err("usage: web_reference <bundle> <output.rgba>".into());
    };
    let checked = validate_table(std::path::Path::new(input))?;
    let ctx = GpuContext::new_headless(&GpuOptions::from_env()).map_err(|e| e.to_string())?;
    let (mut renderer, snapshot) =
        TableRenderer::comparison_frame(&ctx, &checked).map_err(|e| e.to_string())?;
    let image = renderer
        .render_to_image(&ctx, &[], &snapshot)
        .map_err(|e| e.to_string())?;
    std::fs::write(output, image.pixels).map_err(|e| e.to_string())
}
