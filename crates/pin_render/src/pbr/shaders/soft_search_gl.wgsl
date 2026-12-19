// WebGL2 cannot fetch raw depth from a comparison texture. Assume a
// blocker 3 cm in front of the receiver (a ball on the playfield).
fn blocker_search(uv: vec2<f32>, base: f32, g: vec2<f32>, texel: f32, scale: f32, k: i32, search: f32) -> f32 {
    return 0.03;
}
