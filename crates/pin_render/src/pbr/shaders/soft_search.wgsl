// Contact-hardening blocker search over the focus map: (2k + 1)^2 texel
// loads within `search` texels (the turned grid). Returns the depth
// difference (metres along the light) of the blocker nearest the
// receiver plane, the one whose edge sets the penumbra (the silhouette
// of a ball); 0 without any.
fn blocker_search(uv: vec2<f32>, base: f32, g: vec2<f32>, texel: f32, scale: f32, k: i32, search: f32) -> f32 {
    let size = vec2<f32>(textureDimensions(shadow_focus));
    var nearest = 2.0;
    for (var j = -k; j <= k; j = j + 1) {
        for (var i = -k; i <= k; i = i + 1) {
            let o = turn(vec2<f32>(f32(i), f32(j)) * (search / f32(k)));
            let t = vec2<i32>(clamp(floor(uv * size + o), vec2<f32>(0.0), size - 1.0));
            let d = textureLoad(shadow_focus, t, 0);
            let r = base + (g.x * o.x - g.y * o.y) * texel * scale;
            if (d < r) {
                nearest = min(nearest, r - d);
            }
        }
    }
    return select(0.0, nearest / scale, nearest < 2.0);
}
