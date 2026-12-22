// WebGL2: clusters only cull lights outside their finite ranges. Visit all
// lights in submission order and use the same per-pixel range test.
fn light_range(frag_xy: vec2<f32>, depth: f32) -> vec2<u32> {
    return vec2<u32>(0u, frame.cluster_dims.w);
}

fn light_index(offset: u32) -> u32 {
    return offset;
}
