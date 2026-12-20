// Per-fragment light list for devices with storage buffers.
@group(0) @binding(2) var<storage, read> cluster_ranges: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> cluster_indices: array<u32>;

fn light_range(frag_xy: vec2<f32>, depth: f32) -> vec2<u32> {
    return cluster_ranges[cluster_index(frag_xy, depth)];
}

fn light_index(offset: u32) -> u32 {
    return cluster_indices[offset];
}
