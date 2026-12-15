// Cor pixel a pixel (como o passo 2 de fx::apply).
// v0: chroma_lig kr kg kb | v1: limiar suave reflexo - | v2: exposição contraste saturação temperatura
// v3: matiz vibração filtro(-1 = nenhum) força | v4: lut_k lut_n p&b sépia
// v5: lut_min(rgb) vhs | v6: lut_max(rgb) vinheta | v7: quadro linha escurecer clarear

@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var lut: texture_3d<f32>;

fn adjust(c0: vec3<f32>, e: f32, ct: f32, sa: f32, te: f32, ti: f32, vi: f32) -> vec3<f32> {
    var c = c0;
    if (e != 0.0) {
        c = c * pow(2.0, e * 1.5);
    }
    if (te != 0.0) {
        c.x = c.x * (1.0 + 0.18 * te);
        c.z = c.z * (1.0 - 0.18 * te);
    }
    if (ti != 0.0) {
        c.y = c.y * (1.0 - 0.14 * ti);
    }
    if (ct != 0.0) {
        var k: f32;
        if (ct > 0.0) {
            k = 1.0 + ct * 1.2;
        } else {
            k = 1.0 + ct * 0.8;
        }
        c = (c - vec3<f32>(0.5)) * k + vec3<f32>(0.5);
    }
    if (sa != 0.0 || vi != 0.0) {
        let l = luma(c);
        let mx = max(max(c.x, c.y), c.z);
        let mn = min(min(c.x, c.y), c.z);
        let s = clamp(mx - mn, 0.0, 1.0);
        let k = (1.0 + sa) * (1.0 + vi * (1.0 - s) * 1.2);
        c = vec3<f32>(l) + (c - vec3<f32>(l)) * max(k, 0.0);
    }
    return c;
}

fn sepia(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.393 * c.x + 0.769 * c.y + 0.189 * c.z,
        0.349 * c.x + 0.686 * c.y + 0.168 * c.z,
        0.272 * c.x + 0.534 * c.y + 0.131 * c.z,
    );
}

fn lift(c: vec3<f32>, lo: f32, hi: f32) -> vec3<f32> {
    return vec3<f32>(lo) + clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * (hi - lo);
}

fn lerp3(a: vec3<f32>, b: vec3<f32>, k: f32) -> vec3<f32> {
    return a + (b - a) * k;
}

// ordem: Vivid Warm Cool Vintage Cinema Faded Noir Sunset Matte Pastel
fn preset(c: vec3<f32>, f: i32) -> vec3<f32> {
    switch f {
        case 0: { return adjust(c, 0.0, 0.15, 0.35, 0.0, 0.0, 0.2); }
        case 1: { return adjust(c, 0.03, 0.0, 0.1, 0.45, 0.0, 0.0); }
        case 2: { return adjust(c, 0.0, 0.0, 0.0, -0.45, -0.1, 0.0); }
        case 3: {
            let c2 = lerp3(c, sepia(c), 0.35);
            return lift(adjust(c2, 0.0, -0.1, -0.15, 0.2, 0.0, 0.0), 0.08, 0.93);
        }
        case 4: {
            let d = luma(c) - 0.5;
            let c2 = vec3<f32>(c.x + d * 0.16, c.y + d * 0.02, c.z - d * 0.16);
            return adjust(c2, 0.0, 0.18, -0.05, 0.0, 0.0, 0.0);
        }
        case 5: { return lift(adjust(c, 0.0, -0.15, -0.3, 0.0, 0.0, 0.0), 0.1, 0.92); }
        case 6: {
            let l = luma(c);
            return adjust(vec3<f32>(l), -0.03, 0.45, 0.0, 0.0, 0.0, 0.0);
        }
        case 7: {
            let c2 = vec3<f32>(c.x * 1.1, c.y * 0.98, c.z * 0.82);
            return adjust(c2, 0.0, 0.0, 0.1, 0.0, 0.15, 0.0);
        }
        case 8: { return lift(adjust(c, 0.0, -0.05, -0.1, 0.0, 0.0, 0.0), 0.07, 0.94); }
        default: { return lift(adjust(c, 0.08, 0.0, -0.35, 0.0, 0.0, 0.0), 0.1, 1.0); }
    }
}

fn chroma(c: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(-0.1146 * c.x - 0.3854 * c.y + 0.5 * c.z, 0.5 * c.x - 0.4542 * c.y - 0.0458 * c.z);
}

fn lut_at(i: vec3<i32>) -> vec3<f32> {
    return textureLoad(lut, i, 0).xyz;
}

fn lut_sample(c: vec3<f32>) -> vec3<f32> {
    let n = i32(u.v[4].y + 0.5);
    let m = f32(n - 1);
    let mn = u.v[5].xyz;
    let mx = u.v[6].xyz;
    let v = clamp((c - mn) / max(mx - mn, vec3<f32>(1e-6)), vec3<f32>(0.0), vec3<f32>(1.0)) * m;
    let i = min(vec3<i32>(floor(v)), vec3<i32>(n - 2));
    let f = v - vec3<f32>(i);
    var o = vec3<f32>(0.0);
    for (var k = 0; k < 8; k = k + 1) {
        let dr = k & 1;
        let dg = (k >> 1u) & 1;
        let db = (k >> 2u) & 1;
        var w = 1.0;
        if (dr == 1) { w = w * f.x; } else { w = w * (1.0 - f.x); }
        if (dg == 1) { w = w * f.y; } else { w = w * (1.0 - f.y); }
        if (db == 1) { w = w * f.z; } else { w = w * (1.0 - f.z); }
        if (w != 0.0) {
            o = o + lut_at(i + vec3<i32>(dr, dg, db)) * w;
        }
    }
    return o;
}

fn hash(x: u32, y: u32, s: u32) -> f32 {
    var h = (x * 374761393u) ^ (y * 668265263u) ^ (s * 2246822519u);
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffu) / 65535.0;
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    let p = textureLoad(src, px, 0);
    if (p.w <= 0.0) {
        return p;
    }
    var c = p.xyz;
    var a = p.w;
    if (u.v[0].x > 0.5) {
        let kc = u.v[0].yzw;
        let kk = chroma(kc);
        let cc = chroma(c);
        let dd = min(sqrt((cc.x - kk.x) * (cc.x - kk.x) + (cc.y - kk.y) * (cc.y - kk.y)) / 0.5, 1.5);
        let thr = clamp(u.v[1].x, 0.0, 1.0) * 0.8;
        let ka = sstep(thr, thr + clamp(u.v[1].y, 0.001, 1.0) * 0.6 + 0.01, dd);
        if (u.v[1].z > 0.5) {
            let s = 1.0 - sstep(thr, thr + 0.35, dd);
            if (s > 0.0) {
                c = lerp3(c, vec3<f32>(luma(c)), s * 0.85);
            }
        }
        a = a * ka;
        if (a <= 0.0) {
            return vec4<f32>(p.xyz, 0.0);
        }
    }
    let v2 = u.v[2];
    let v3 = u.v[3];
    c = adjust(c, v2.x, v2.y, v2.z, v2.w, v3.x, v3.y);
    if (v3.z >= 0.0) {
        let cl = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
        c = lerp3(c, preset(cl, i32(v3.z + 0.5)), clamp(v3.w, 0.0, 1.0));
    }
    let v4 = u.v[4];
    if (v4.x > 0.0 && v4.y >= 2.0) {
        let cl = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
        c = lerp3(c, lut_sample(cl), v4.x);
    }
    if (v4.z > 0.0) {
        c = lerp3(c, vec3<f32>(luma(c)), v4.z);
    }
    if (v4.w > 0.0) {
        c = lerp3(c, sepia(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0))), v4.w);
    }
    let vhs = u.v[5].w;
    let v7 = u.v[7];
    if (vhs > 0.0) {
        c = lerp3(c, vec3<f32>(luma(c)), 0.25 * vhs);
        c = vec3<f32>(c.x * (1.0 + 0.05 * vhs), c.y, c.z * (1.0 + 0.08 * vhs));
        let line = (u32(f32(px.y) / v7.y) % 2u) == 0u;
        var k = 1.0;
        if (line) {
            k = 1.0 - 0.12 * vhs;
        }
        let n = (hash(u32(px.x), u32(px.y), u32(v7.x)) - 0.5) * 0.12 * vhs;
        c = c * k + vec3<f32>(n);
        c = vec3<f32>(0.06 * vhs) + c * (1.0 - 0.1 * vhs);
    }
    let vig = u.v[6].w;
    if (vig > 0.0) {
        let dim = vec2<f32>(textureDimensions(src));
        let ctr = dim / 2.0;
        let dx = (f32(px.x) + 0.5 - ctr.x) / ctr.x;
        let dy = (f32(px.y) + 0.5 - ctr.y) / ctr.y;
        let d = sqrt(dx * dx + dy * dy) / 1.4142135;
        c = c * (1.0 - vig * 0.85 * sstep(0.35, 1.0, d));
    }
    if (v7.z > 0.0) {
        c = c * (1.0 - v7.z);
    }
    if (v7.w > 0.0) {
        c = c + (vec3<f32>(1.0) - c) * v7.w;
    }
    return vec4<f32>(c, a);
}
