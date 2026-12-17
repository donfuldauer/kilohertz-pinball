
// Browser single-sample PBR. GL converts the clip-depth interval twice.
// Rounding in that conversion can swap the visible surface where two
// triangles nearly meet. Both rasterizers provide reciprocal clip W.
// For perspective cameras W is positive view depth in metres, so
// d / (1 m + d) preserves depth order with good precision at table scale.
// The projection still performs the near/far clipping. The MSAA pipelines
// retain hardware depth at each sample rather than overriding every sample.
struct BrowserFragment {
    @builtin(frag_depth) depth: f32,
    @location(0) color: vec4<f32>,
};

fn browser_fragment(clip: vec4<f32>, color: vec4<f32>) -> BrowserFragment {
    return BrowserFragment(1.0 / (1.0 + clip.w), color);
}

@fragment
fn fs_browser_opaque(in: VsOut, @builtin(front_facing) front: bool) -> BrowserFragment {
    return browser_fragment(in.clip, opaque(in, front, vec2<f32>(0.0)));
}

@fragment
fn fs_browser_ball(in: VsOut, @builtin(front_facing) front: bool) -> BrowserFragment {
    return browser_fragment(in.clip, opaque(in, front, draw.sphere.xy));
}

@fragment
fn fs_browser_blended(in: VsOut, @builtin(front_facing) front: bool) -> BrowserFragment {
    let s = shade(in, front, draw.sphere.xy);
    return browser_fragment(in.clip, vec4<f32>(s.color, s.alpha));
}

@fragment
fn fs_browser_opaque_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> BrowserFragment {
    let s = shade_textured(in, front);
    return browser_fragment(in.clip, vec4<f32>(s.color, scene_alpha(in.view_depth)));
}

@fragment
fn fs_browser_blended_tex(in: VsOutTex, @builtin(front_facing) front: bool) -> BrowserFragment {
    let s = shade_textured(in, front);
    return browser_fragment(in.clip, vec4<f32>(s.color, s.alpha));
}
