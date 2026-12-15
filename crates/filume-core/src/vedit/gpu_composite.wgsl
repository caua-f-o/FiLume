// Composição de uma camada (como draw_masked da CPU).
// v0: cx cy hw hh | v1: sin cos u0 v0 | v2: u1 v1 flip_h flip_v
// v3: opacidade modo tem_máscara - | v4: região x0 y0 x1 y1 (pixels)
// v5: tipo mcx mcy hx | v6: hy msin mcos arredondar
// v7: suavizar expandir inverter tem_grade | v8: caixa do polígono
// v9: grade x0 y0 passo nx | v10: ny

@group(0) @binding(1) var dst: texture_2d<f32>;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var grid: texture_2d<f32>;

fn ld(p: vec2<i32>) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(src)) - vec2<i32>(1, 1);
    return textureLoad(src, clamp(p, vec2<i32>(0, 0), d), 0);
}

fn bil(p: vec2<f32>) -> vec4<f32> {
    let f0 = floor(p);
    let fr = p - f0;
    let i0 = vec2<i32>(f0);
    let a = ld(i0);
    let b = ld(i0 + vec2<i32>(1, 0));
    let c = ld(i0 + vec2<i32>(0, 1));
    let d = ld(i0 + vec2<i32>(1, 1));
    return (a * (1.0 - fr.x) + b * fr.x) * (1.0 - fr.y) + (c * (1.0 - fr.x) + d * fr.x) * fr.y;
}

// ---- máscara ----

fn grid_at(x: f32, y: f32) -> vec2<f32> {
    let g = u.v[9];
    let nx = i32(g.w);
    let ny = i32(u.v[10].x);
    let fx = (x - g.x) / g.z;
    let fy = (y - g.y) / g.z;
    if (fx < 0.0 || fy < 0.0) {
        return vec2<f32>(0.0, 0.0);
    }
    let i = i32(fx);
    let j = i32(fy);
    if (i + 1 >= nx || j + 1 >= ny) {
        return vec2<f32>(0.0, 0.0);
    }
    let tx = fx - f32(i);
    let ty = fy - f32(j);
    let a = textureLoad(grid, vec2<i32>(i, j), 0).x;
    let b = textureLoad(grid, vec2<i32>(i + 1, j), 0).x;
    let c = textureLoad(grid, vec2<i32>(i, j + 1), 0).x;
    let d = textureLoad(grid, vec2<i32>(i + 1, j + 1), 0).x;
    return vec2<f32>((a * (1.0 - tx) + b * tx) * (1.0 - ty) + (c * (1.0 - tx) + d * tx) * ty, 1.0);
}

fn mask_sdf(x: f32, y: f32) -> f32 {
    let kind = u.v[5].x;
    let hx = u.v[5].w;
    let hy = u.v[6].x;
    if (kind < 0.5) {
        let r = u.v[6].w;
        let qx = abs(x) - (hx - r);
        let qy = abs(y) - (hy - r);
        return sqrt(max(qx, 0.0) * max(qx, 0.0) + max(qy, 0.0) * max(qy, 0.0)) + min(max(qx, qy), 0.0) - r;
    }
    if (kind < 1.5) {
        let px = x / hx;
        let py = y / hy;
        let k0 = sqrt(px * px + py * py);
        if (k0 < 1e-6) {
            return -min(hx, hy);
        }
        let qx = x / (hx * hx);
        let qy = y / (hy * hy);
        let k1 = sqrt(qx * qx + qy * qy);
        return k0 * (k0 - 1.0) / k1;
    }
    if (kind < 2.5) {
        return abs(y) - hy;
    }
    if (kind < 3.5) {
        return y;
    }
    if (u.v[7].w < 0.5) {
        return 1e6;
    }
    let g = grid_at(x, y);
    if (g.y > 0.5) {
        return g.x;
    }
    // fora da grade: distância até a caixa do polígono
    let bb = u.v[8];
    let ox = max(max(bb.x - x, x - bb.z), 0.0);
    let oy = max(max(bb.y - y, y - bb.w), 0.0);
    return sqrt(ox * ox + oy * oy);
}

fn mask_cov(lx: f32, ly: f32) -> f32 {
    let dx = lx - u.v[5].y;
    let dy = ly - u.v[5].z;
    let s = u.v[6].y;
    let c = u.v[6].z;
    let x = dx * c + dy * s;
    let y = -dx * s + dy * c;
    let d = mask_sdf(x, y) - u.v[7].y;
    let f = u.v[7].x;
    var cov: f32;
    if (f < 0.5) {
        cov = clamp(0.5 - d, 0.0, 1.0);
    } else {
        cov = 1.0 - sstep(-f / 2.0, f / 2.0, d);
    }
    if (u.v[7].z > 0.5) {
        return 1.0 - cov;
    }
    return cov;
}

// ---- mesclagem (W3C Compositing) ----

fn blum(c: vec3<f32>) -> f32 {
    return 0.3 * c.x + 0.59 * c.y + 0.11 * c.z;
}

fn clip_color(c: vec3<f32>) -> vec3<f32> {
    let l = blum(c);
    let n = min(min(c.x, c.y), c.z);
    let x = max(max(c.x, c.y), c.z);
    var o = c;
    if (n < 0.0 && l - n > 1e-6) {
        o = vec3<f32>(l) + (o - vec3<f32>(l)) * l / (l - n);
    }
    if (x > 1.0 && x - l > 1e-6) {
        o = vec3<f32>(l) + (o - vec3<f32>(l)) * (1.0 - l) / (x - l);
    }
    return o;
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    return clip_color(c + vec3<f32>(l - blum(c)));
}

fn bsat(c: vec3<f32>) -> f32 {
    return max(max(c.x, c.y), c.z) - min(min(c.x, c.y), c.z);
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let n = min(min(c.x, c.y), c.z);
    let x = max(max(c.x, c.y), c.z);
    if (x - n <= 1e-6) {
        return vec3<f32>(0.0);
    }
    return (c - vec3<f32>(n)) * s / (x - n);
}

fn hard_light(d: f32, s: f32) -> f32 {
    if (s <= 0.5) {
        return d * 2.0 * s;
    }
    let s2 = 2.0 * s - 1.0;
    return d + s2 - d * s2;
}

// modos na ordem de Blend::ALL
fn ch(m: i32, d: f32, s: f32) -> f32 {
    switch m {
        case 1: { return min(d, s); }
        case 2: { return d * s; }
        case 3: {
            if (d >= 1.0) { return 1.0; }
            if (s <= 0.0) { return 0.0; }
            return 1.0 - min((1.0 - d) / s, 1.0);
        }
        case 4: { return max(d, s); }
        case 5: { return d + s - d * s; }
        case 6: {
            if (d <= 0.0) { return 0.0; }
            if (s >= 1.0) { return 1.0; }
            return min(d / (1.0 - s), 1.0);
        }
        case 7: { return min(d + s, 1.0); }
        case 8: { return hard_light(s, d); }
        case 9: {
            if (s <= 0.5) {
                return d - (1.0 - 2.0 * s) * d * (1.0 - d);
            }
            var dd: f32;
            if (d <= 0.25) {
                dd = ((16.0 * d - 12.0) * d + 4.0) * d;
            } else {
                dd = sqrt(d);
            }
            return d + (2.0 * s - 1.0) * (dd - d);
        }
        case 10: { return hard_light(d, s); }
        case 11: { return abs(d - s); }
        case 12: { return d + s - 2.0 * d * s; }
        default: { return s; }
    }
}

fn blend3(m: i32, d: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    switch m {
        case 13: { return set_lum(set_sat(s, bsat(d)), blum(d)); }
        case 14: { return set_lum(set_sat(d, bsat(s)), blum(d)); }
        case 15: { return set_lum(s, blum(d)); }
        case 16: { return set_lum(d, blum(s)); }
        default: { return vec3<f32>(ch(m, d.x, s.x), ch(m, d.y, s.y), ch(m, d.z, s.z)); }
    }
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vec2<i32>(floor(pos.xy));
    let d = textureLoad(dst, px, 0);
    let r = u.v[4];
    if (f32(px.x) < r.x || f32(px.x) >= r.z || f32(px.y) < r.y || f32(px.y) >= r.w) {
        return d;
    }
    let g0 = u.v[0];
    let g1 = u.v[1];
    let g2 = u.v[2];
    let dx = f32(px.x) + 0.5 - g0.x;
    let dy = f32(px.y) + 0.5 - g0.y;
    let lx = dx * g1.y + dy * g1.x;
    let ly = -dx * g1.x + dy * g1.y;
    var cov = clamp(g0.z - abs(lx) + 0.5, 0.0, 1.0) * clamp(g0.w - abs(ly) + 0.5, 0.0, 1.0);
    if (cov <= 0.0) {
        return d;
    }
    if (u.v[3].z > 0.5) {
        cov = cov * mask_cov(lx, ly);
        if (cov <= 0.0) {
            return d;
        }
    }
    var fu = (lx / g0.z + 1.0) * 0.5;
    var fv = (ly / g0.w + 1.0) * 0.5;
    if (g2.z > 0.5) {
        fu = 1.0 - fu;
    }
    if (g2.w > 0.5) {
        fv = 1.0 - fv;
    }
    let dim = vec2<f32>(textureDimensions(src));
    let su = (g1.z + clamp(fu, 0.0, 1.0) * (g2.x - g1.z)) * dim.x - 0.5;
    let sv = (g1.w + clamp(fv, 0.0, 1.0) * (g2.y - g1.w)) * dim.y - 0.5;
    let sp = bil(vec2<f32>(su, sv));
    let a = sp.w * u.v[3].x * cov;
    if (a <= 0.0) {
        return d;
    }
    let m = i32(u.v[3].y + 0.5);
    var c = sp.xyz;
    if (m != 0) {
        c = blend3(m, d.xyz, sp.xyz);
    }
    return vec4<f32>(d.xyz * (1.0 - a) + c * a, 1.0);
}
