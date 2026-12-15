// Passos auxiliares: desfoque (como fx::soft_blur), brilho e o deslocamento de cor do VHS.

@group(0) @binding(1) var t1: texture_2d<f32>;
@group(0) @binding(2) var t2: texture_2d<f32>;

fn ld1(p: vec2<i32>) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(t1)) - vec2<i32>(1, 1);
    return textureLoad(t1, clamp(p, vec2<i32>(0, 0), d), 0);
}

// v0: pré-multiplicar(1/0) escala(1 ou 2)
fn pre(p: vec2<i32>) -> vec4<f32> {
    let c = ld1(p);
    if (u.v[0].x > 0.5) {
        return vec4<f32>(c.xyz * c.w, c.w);
    }
    return c;
}

@fragment
fn fs_down(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    if (u.v[0].y < 1.5) {
        return pre(px);
    }
    let q = px * 2;
    return (pre(q) + pre(q + vec2<i32>(1, 0)) + pre(q + vec2<i32>(0, 1)) + pre(q + vec2<i32>(1, 1))) * 0.25;
}

// v0: direção (0 = horizontal) raio
@fragment
fn fs_box(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    let r = i32(u.v[0].y + 0.5);
    var dir = vec2<i32>(1, 0);
    if (u.v[0].x > 0.5) {
        dir = vec2<i32>(0, 1);
    }
    var acc = vec4<f32>(0.0);
    for (var k = -r; k <= r; k = k + 1) {
        acc = acc + ld1(px + dir * k);
    }
    return acc / f32(2 * r + 1);
}

// amplia de volta (bilinear) e desfaz a pré-multiplicação
@fragment
fn fs_up(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<f32>(floor(pos.xy));
    let sd = vec2<i32>(textureDimensions(t1));
    let smax = vec2<f32>(sd - vec2<i32>(1, 1));
    let v = clamp((px + vec2<f32>(0.5)) * u.v[0].xy - vec2<f32>(0.5), vec2<f32>(0.0), smax);
    let i0 = vec2<i32>(floor(v));
    let i1 = min(i0 + vec2<i32>(1, 1), sd - vec2<i32>(1, 1));
    let f = v - vec2<f32>(i0);
    let a = textureLoad(t1, i0, 0);
    let b = textureLoad(t1, vec2<i32>(i1.x, i0.y), 0);
    let c = textureLoad(t1, vec2<i32>(i0.x, i1.y), 0);
    let d = textureLoad(t1, i1, 0);
    let o = (a * (1.0 - f.x) + b * f.x) * (1.0 - f.y) + (c * (1.0 - f.x) + d * f.x) * f.y;
    if (o.w > 0.0) {
        return vec4<f32>(o.xyz / o.w, o.w);
    }
    return vec4<f32>(0.0, 0.0, 0.0, o.w);
}

// realces (para o brilho): cor × suavização da luminância, truncada como na CPU
@fragment
fn fs_bright(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = textureLoad(t1, vec2<i32>(floor(pos.xy)), 0);
    let k = sstep(0.55, 0.9, luma(p.xyz));
    return vec4<f32>(floor(p.xyz * 255.0 * k + vec3<f32>(1e-3)) / 255.0, p.w);
}

// v0: força
@fragment
fn fs_glow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    let o = textureLoad(t1, px, 0);
    let b = textureLoad(t2, px, 0);
    let s = min(b.xyz * u.v[0].x, vec3<f32>(1.0));
    return vec4<f32>(vec3<f32>(1.0) - (vec3<f32>(1.0) - o.xyz) * (vec3<f32>(1.0) - s), o.w);
}

// v0: deslocamento (pixels)
@fragment
fn fs_shift(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    let d = i32(u.v[0].x);
    let p = ld1(px);
    let r = ld1(px - vec2<i32>(d, 0)).x;
    let b = ld1(px + vec2<i32>(d, 0)).z;
    return vec4<f32>(r, p.y, b, p.w);
}
