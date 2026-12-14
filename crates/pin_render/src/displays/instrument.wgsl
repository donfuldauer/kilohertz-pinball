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
