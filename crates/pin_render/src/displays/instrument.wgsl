// Historical score instruments, one instance per independently driven cell.
// All colour is display encoded and multiplied by opacity at the end.
fn paper_digit(g: i32, uv: vec2<f32>, aa: f32) -> f32 {
    let dist = glyph_dist(g, uv * vec2<f32>(5.0, 7.0));
    return 1.0 - smoothstep(0.49-aa, 0.49+aa, dist);
}

fn mechanical(uv: vec2<f32>, tint: vec3<f32>, data: vec4<f32>, aa: f32) -> vec3<f32> {
    let x = uv.x - 0.5;
    let y = uv.y - 0.5;
    let rim = vec3<f32>(0.155, 0.105, 0.064);
    let ink = vec3<f32>(0.078,0.054,0.042);
    if (data.x < 4.5) {
        // A rotating drum seen through a recessed rectangular opening. Roll
        // upwards, compressing the print as it turns out of view.
        let v = y * (1.0 + 0.52*y*y) + data.w;
        let glyph = i32(select(data.y,data.z,v>=0.5)+0.5);
        let local = vec2<f32>(x*1.49,fract(v+0.5)*1.32-0.66)+vec2<f32>(0.5);
        let numeral = paper_digit(glyph,local,aa*5.0);
        let roll = 1.0-1.44*y*y + 0.09*exp(-180.0*(y+0.16)*(y+0.16));
        let paper = mix(tint,ink,numeral)*roll;
        let shadow = smoothstep(0.0,0.10,0.46-abs(y))*smoothstep(0.0,0.045,0.45-abs(x));
        let bevel = rim + vec3<f32>(0.32,0.23,0.12)*smoothstep(0.43,0.46,abs(y));
        return mix(bevel,paper,shadow);
    }
    // Ten printed ticks on each paper dial. The small pointer moves
    // clockwise across zero, independently of the printed decade value.
    let p = vec2<f32>(x, y);
    let radius = length(p);
    let angle = atan2(p.x,-p.y+0.00001);
    let theta = (data.y+((data.z-data.y+10.0)%10.0)*data.w)*0.62831853;
    let direction = vec2<f32>(sin(theta),-cos(theta));
    let needle = seg_dist(p,0.255*direction,0.419*direction);
    let ring = 1.0-smoothstep(0.426-aa,0.426+aa,radius);
    let marks = smoothstep(0.96-aa,0.96+aa,cos(10.0*angle))*smoothstep(0.339,0.355,radius);
    let numeral = paper_digit(i32(select(data.y,data.z,data.w>=0.5)+0.5)+16,p*vec2<f32>(3.3,2.4)+vec2<f32>(0.5),aa*9.0);
    let face = mix(tint,ink,max(marks,numeral));
    let brass = mix(rim,vec3<f32>(0.94,0.7,0.29),max(0.0,1.0-abs(radius-0.444)*43.0));
    let dial = mix(brass,face,ring);
    return mix(dial,vec3<f32>(0.82,0.075,0.03),1.0-smoothstep(0.022-aa,0.022+aa,needle));
}

fn segment_light(d: f32, mask_bits: u32, bit: u32, aa: f32) -> f32 {
    let on = (mask_bits & (1u << bit)) != 0u;
    let bar = 1.0 - smoothstep(0.031-aa,0.031+aa,d);
    let glow = 0.35 * exp(-19.0 * d);
    return select(0.065*bar,bar+glow,on);
}

// Chamfered ends leave the sliver of dark glass between neighbouring bars.
fn bar_distance(p:vec2<f32>, half_length:f32)->f32 {
    return max(abs(p.y),abs(p.x)+abs(p.y)-half_length+0.038);
}

fn segmented(uv: vec2<f32>, tint: vec3<f32>, data: vec4<f32>) -> vec3<f32> {
    let aa = clamp(0.68/max(data.z,1.0),0.001,0.09);
    let bits = u32(data.y+0.5);
    let p = vec2<f32>((uv.x-0.5)*0.65+(uv.y-0.5)*0.043,uv.y-0.5);
    let q = abs(p);
    let top = p.y < 0.0;
    let left = p.x < 0.0;
    let h = bar_distance(vec2<f32>(q.x,q.y-0.37),0.205);
    let v = bar_distance(vec2<f32>(q.y-0.185,q.x-0.205),0.185);
    let side = select(select(2u,1u,top),select(4u,5u,top),left);
    var light = segment_light(h,bits,select(3u,0u,top),aa)+segment_light(v,bits,side,aa);
    if (data.x < 6.5) {
        light += segment_light(bar_distance(p,0.205),bits,6u,aa);
    } else {
        let mid = bar_distance(vec2<f32>(q.x-0.1025,q.y),0.1025);
        let stem = bar_distance(vec2<f32>(q.y-0.185,q.x),0.185);
        let diag = seg_dist(q,vec2<f32>(0.038,0.069),vec2<f32>(0.164,0.296));
        let diag_bit = select(select(11u,10u,top),select(13u,8u,top),left);
        light += segment_light(mid,bits,select(7u,6u,left),aa);
        light += segment_light(stem,bits,select(12u,9u,top),aa);
        light += segment_light(diag,bits,diag_bit,aa);
    }
    let filter_glass = vec3<f32>(0.041,0.018,0.015)+tint*0.02*(1.0-uv.y);
    return min(vec3<f32>(1.0),filter_glass + tint*light + vec3<f32>(0.19)*max(light-0.82,0.0));
}

// ---------------------------------------------------------------------------
// Customised devices. Everything above is today's look and stays untouched:
// a device without customisation never reaches the functions below.

// Coverage of an 8x16 bitmap digit (atlas rows 7..23) at `uv` in 0..1:
// the union of the lit cells as squares, softened by `aa` cell units.
fn lit16(d: i32, q: vec2<i32>) -> bool {
    if (q.x < 0 || q.y < 0 || q.x >= 8 || q.y >= 16) {
        return false;
    }
    return textureLoad(font, vec2<i32>(d * 8 + q.x, 7 + q.y), 0).r > 0.5;
}

fn paper_digit16(d: i32, uv: vec2<f32>, aa: f32) -> f32 {
    let p = uv * vec2<f32>(8.0, 16.0);
    let c = vec2<i32>(floor(p));
    var dist = 1.0e9;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let q = c + vec2<i32>(dx, dy);
            if (!lit16(d, q)) {
                continue;
            }
            let e = abs(p - (vec2<f32>(q) + vec2<f32>(0.5))) - vec2<f32>(0.5);
            dist = min(dist, length(max(e, vec2<f32>(0.0))) + min(max(e.x, e.y), 0.0));
        }
    }
    return 1.0 - smoothstep(-aa, aa, dist);
}

// `mechanical` with the customisable colours, tick count and numeral font.
// `data` is (kind, previous digit, digit, phase) with plain digits 0..9.
fn mechanical_custom(uv: vec2<f32>, tint: vec3<f32>, data: vec4<f32>, aa: f32,
                     ink: vec3<f32>, rim: vec3<f32>, pointer: vec3<f32>,
                     ticks: f32, font16: bool) -> vec3<f32> {
    let x = uv.x - 0.5;
    let y = uv.y - 0.5;
    if (data.x < 4.5) {
        let v = y * (1.0 + 0.52*y*y) + data.w;
        let digit = i32(select(data.y,data.z,v>=0.5)+0.5);
        let local = vec2<f32>(x*1.49,fract(v+0.5)*1.32-0.66)+vec2<f32>(0.5);
        var numeral = 0.0;
        if (font16) {
            numeral = paper_digit16(digit,local,aa*9.0);
        } else {
            numeral = paper_digit(digit+16,local,aa*5.0);
        }
        let roll = 1.0-1.44*y*y + 0.09*exp(-180.0*(y+0.16)*(y+0.16));
        let paper = mix(tint,ink,numeral)*roll;
        let shadow = smoothstep(0.0,0.10,0.46-abs(y))*smoothstep(0.0,0.045,0.45-abs(x));
        let bevel = rim + vec3<f32>(0.32,0.23,0.12)*smoothstep(0.43,0.46,abs(y));
        return mix(bevel,paper,shadow);
    }
    let p = vec2<f32>(x, y);
    let radius = length(p);
    let angle = atan2(p.x,-p.y+0.00001);
    let theta = (data.y+((data.z-data.y+10.0)%10.0)*data.w)*0.62831853;
    let direction = vec2<f32>(sin(theta),-cos(theta));
    let needle = seg_dist(p,0.255*direction,0.419*direction);
    let ring = 1.0-smoothstep(0.426-aa,0.426+aa,radius);
    let marks = smoothstep(0.96-aa,0.96+aa,cos(ticks*angle))*smoothstep(0.339,0.355,radius);
    let numeral = paper_digit(i32(select(data.y,data.z,data.w>=0.5)+0.5)+16,p*vec2<f32>(3.3,2.4)+vec2<f32>(0.5),aa*9.0);
    let face = mix(tint,ink,max(marks,numeral));
    let brass = mix(rim,vec3<f32>(0.94,0.7,0.29),max(0.0,1.0-abs(radius-0.444)*43.0));
    let dial = mix(brass,face,ring);
    return mix(dial,pointer,1.0-smoothstep(0.022-aa,0.022+aa,needle));
}

// One segment of a customised display: (light of the bar itself with
// today's 0.35 bloom, halo falloff, lit coverage). `ghost` is the unlit
// level.
fn segment_terms(d: f32, mask_bits: u32, bit: u32, aa: f32, ghost: f32) -> vec3<f32> {
    let on = (mask_bits & (1u << bit)) != 0u;
    let bar = 1.0 - smoothstep(0.031-aa,0.031+aa,d);
    let fall = exp(-19.0 * d);
    return select(vec3<f32>(ghost*bar, 0.0, 0.0), vec3<f32>(bar, fall, bar), on);
}

fn add_segment(acc: vec3<f32>, t: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(acc.x + t.x, acc.y + t.y, max(acc.z, t.z));
}

// `segmented` with a custom ghosting and glow (`look`) and, when `dots`,
// the period (bit 14) and comma (bit 15) at the bottom right of the cell.
// The glow scales the halo on the glass around lit segments. Wherever a lit
// segment covers the pixel the bloom stays today's 0.35, so the glow never
// changes a lit segment and at glow 0.35 the light is today's.
fn segmented_custom(uv: vec2<f32>, tint: vec3<f32>, data: vec4<f32>, bits: u32,
                    look: vec2<f32>, dots: bool) -> vec3<f32> {
    let aa = clamp(0.68/max(data.z,1.0),0.001,0.09);
    let g = look.x;
    let p = vec2<f32>((uv.x-0.5)*0.65+(uv.y-0.5)*0.043,uv.y-0.5);
    let q = abs(p);
    let top = p.y < 0.0;
    let left = p.x < 0.0;
    let h = bar_distance(vec2<f32>(q.x,q.y-0.37),0.205);
    let v = bar_distance(vec2<f32>(q.y-0.185,q.x-0.205),0.185);
    let side = select(select(2u,1u,top),select(4u,5u,top),left);
    var acc = segment_terms(h,bits,select(3u,0u,top),aa,g);
    acc = add_segment(acc, segment_terms(v,bits,side,aa,g));
    if (data.x < 6.5) {
        acc = add_segment(acc, segment_terms(bar_distance(p,0.205),bits,6u,aa,g));
    } else {
        let mid = bar_distance(vec2<f32>(q.x-0.1025,q.y),0.1025);
        let stem = bar_distance(vec2<f32>(q.y-0.185,q.x),0.185);
        let diag = seg_dist(q,vec2<f32>(0.038,0.069),vec2<f32>(0.164,0.296));
        let diag_bit = select(select(11u,10u,top),select(13u,8u,top),left);
        acc = add_segment(acc, segment_terms(mid,bits,select(7u,6u,left),aa,g));
        acc = add_segment(acc, segment_terms(stem,bits,select(12u,9u,top),aa,g));
        acc = add_segment(acc, segment_terms(diag,bits,diag_bit,aa,g));
    }
    if (dots) {
        // The dot lights for a period or a comma; the tail for a comma only.
        let centre = vec2<f32>(0.272,0.392);
        let dot_bits = select(0u,1u,(bits & 0xc000u) != 0u) | select(0u,2u,(bits & 0x8000u) != 0u);
        let dot = max(length(p-centre)-0.012,0.0);
        let tail = seg_dist(p,centre+vec2<f32>(-0.012,0.03),centre+vec2<f32>(-0.03,0.066));
        acc = add_segment(acc, segment_terms(dot,dot_bits,0u,aa,g));
        acc = add_segment(acc, segment_terms(tail,dot_bits,1u,aa,g));
    }
    let light = acc.x + select(look.y, 0.35, acc.z > 0.0) * acc.y;
    let filter_glass = vec3<f32>(0.041,0.018,0.015)+tint*0.02*(1.0-uv.y);
    return min(vec3<f32>(1.0),filter_glass + tint*light + vec3<f32>(0.19)*max(light-0.82,0.0));
}

// A customised tally, reel or segment cell. Its look is in the style
// texture bound as `image`; see `InstrumentCell::style_texels`.
fn style_texel(i: i32) -> vec3<f32> {
    return textureLoad(image, vec2<i32>(i, 0), 0).rgb;
}

fn style_byte(v: f32) -> u32 {
    return u32(v * 255.0 + 0.5);
}

fn custom_instrument(uv: vec2<f32>, tint: vec3<f32>, kind: u32, data: vec4<f32>,
                     aa: f32) -> vec3<f32> {
    let flags_texel = style_texel(2);
    let flags = style_byte(flags_texel.r);
    if (kind >= 6u) {
        let g = style_texel(3);
        let h = style_texel(4);
        let ghost = f32(style_byte(g.r) * 256u + style_byte(g.g)) / 65535.0 * 0.5;
        let glow = f32(style_byte(h.r) * 256u + style_byte(h.g)) / 65535.0;
        let bits = u32(data.y + 0.5);
        let cell = vec4<f32>(f32(kind), data.y, data.z, 0.0);
        return segmented_custom(uv, tint, cell, bits, vec2<f32>(ghost, glow), (flags & 8u) != 0u);
    }
    let ink = select(vec3<f32>(0.078,0.054,0.042), style_texel(0), (flags & 1u) != 0u);
    let accent = style_texel(1);
    let has_accent = (flags & 2u) != 0u;
    let rim = select(vec3<f32>(0.155, 0.105, 0.064), accent, has_accent && kind == 4u);
    let pointer = select(vec3<f32>(0.82,0.075,0.03), accent, has_accent && kind == 5u);
    let ticks = f32(style_byte(flags_texel.g));
    // Reels carry atlas slots (digit + 16), the tally plain digits.
    let offset = select(0.0, 16.0, kind == 4u);
    let cell = vec4<f32>(f32(kind), data.y - offset, data.z - offset, data.w);
    return mechanical_custom(uv, tint, cell, aa, ink, rim, pointer, ticks, (flags & 4u) != 0u);
}

// One score lamp: a flat disc of the lit or unlit colour (`color`,
// premultiplied) out to the radius, and for a lit lamp a halo of strength
// `data.y` that fades to nothing at two radii. The quad spans two radii
// each side of the centre; `data.z` is the radius in pixels.
fn score_lamp(uv: vec2<f32>, color: vec4<f32>, data: vec4<f32>) -> vec4<f32> {
    let d = length((uv - vec2<f32>(0.5)) * 4.0);
    let aa = 1.0 / max(data.z, 1.0);
    let cover = 1.0 - smoothstep(1.0, 1.0 + aa, d);
    let halo = data.y * (1.0 - smoothstep(1.0, 2.0, d)) * (1.0 - cover);
    return vec4<f32>(min(color.rgb * (cover + halo), vec3<f32>(color.a)), color.a * cover);
}
