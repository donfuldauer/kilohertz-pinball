// Ball trails (#534 KP-237). The ribbon is expanded on the CPU
// (`trails::build_vertices`): each vertex arrives in clip space with its
// straight (not premultiplied) colour and alpha. The trail pipeline blends
// it alpha-over (src_alpha, one_minus_src_alpha) into the colour channels
// only; the occluder pipeline of the offscreen test helper draws it opaque.

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs(@location(0) clip: vec4<f32>, @location(1) color: vec4<f32>) -> VsOut {
    var out: VsOut;
    out.pos = clip;
    out.color = color;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
