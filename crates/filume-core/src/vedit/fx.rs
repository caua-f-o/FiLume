//! Efeitos de imagem por camada: ajustes de cor, filtros prontos, LUT .cube,
//! fundo verde (chroma key), desfoque, vinheta, P&B, sépia, VHS, glitch e
//! brilho. Tudo em RGBA de 8 bits, com alfa direto (não pré-multiplicado).

use super::media::Frame;
use super::project::{ChromaKey, ColorAdjust, EffectKind, Filter, Item};
use crate::Result;

/// LUT 3D (arquivo .cube).
#[derive(Clone, Debug)]
pub struct Lut3 {
    n: usize,
    data: Vec<[f32; 3]>,
    min: [f32; 3],
    max: [f32; 3],
}

impl Lut3 {
    pub fn load(path: &std::path::Path) -> Result<Lut3> {
        let s = std::fs::read_to_string(path).map_err(|e| format!("não foi possível ler a LUT: {e}"))?;
        Lut3::parse(&s)
    }

    pub fn parse(s: &str) -> Result<Lut3> {
        let mut n = 0usize;
        let mut data = Vec::new();
        let (mut min, mut max) = ([0f32; 3], [1f32; 3]);
        for line in s.lines() {
            let l = line.trim();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let mut parts = l.split_whitespace();
            let first = parts.next().unwrap_or("");
            let nums = |p: std::str::SplitWhitespace| -> Vec<f32> { p.filter_map(|x| x.parse().ok()).collect() };
            match first {
                "LUT_3D_SIZE" => n = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0),
                "LUT_1D_SIZE" => return Err("só LUTs 3D (.cube) são aceitas".into()),
                "DOMAIN_MIN" => {
                    let v = nums(parts);
                    if v.len() == 3 {
                        min = [v[0], v[1], v[2]];
                    }
                }
                "DOMAIN_MAX" => {
                    let v = nums(parts);
                    if v.len() == 3 {
                        max = [v[0], v[1], v[2]];
                    }
                }
                "TITLE" | "LUT_3D_INPUT_RANGE" => {}
                _ => {
                    if let Ok(r) = first.parse::<f32>() {
                        let v = nums(parts);
                        if v.len() >= 2 {
                            data.push([r, v[0], v[1]]);
                        }
                    }
                }
            }
        }
        if !(2..=256).contains(&n) || data.len() != n * n * n {
            return Err("arquivo .cube inválido ou incompleto".into());
        }
        Ok(Lut3 { n, data, min, max })
    }

    /// Lado do cubo, valores (r varia mais rápido) e domínio (mín., máx.).
    pub fn raw(&self) -> (usize, &[[f32; 3]], [f32; 3], [f32; 3]) {
        (self.n, &self.data, self.min, self.max)
    }

    /// Cor de saída (0..1) para a cor de entrada (0..1), interpolação trilinear.
    fn sample(&self, c: [f32; 3]) -> [f32; 3] {
        let n = self.n;
        let m = (n - 1) as f32;
        let mut idx = [0usize; 3];
        let mut fr = [0f32; 3];
        for k in 0..3 {
            let v = ((c[k] - self.min[k]) / (self.max[k] - self.min[k]).max(1e-6)).clamp(0.0, 1.0) * m;
            let i = (v.floor() as usize).min(n - 2);
            idx[k] = i;
            fr[k] = v - i as f32;
        }
        let at = |r: usize, g: usize, b: usize| self.data[r + g * n + b * n * n];
        let mut o = [0f32; 3];
        for (dr, wr) in [(0, 1.0 - fr[0]), (1, fr[0])] {
            for (dg, wg) in [(0, 1.0 - fr[1]), (1, fr[1])] {
                for (db, wb) in [(0, 1.0 - fr[2]), (1, fr[2])] {
                    let w = wr * wg * wb;
                    if w == 0.0 {
                        continue;
                    }
                    let v = at(idx[0] + dr, idx[1] + dg, idx[2] + db);
                    for k in 0..3 {
                        o[k] += v[k] * w;
                    }
                }
            }
        }
        o
    }
}

/// O que vem de fora do item (transições).
#[derive(Clone, Copy, Debug, Default)]
pub struct Extra {
    /// Escurecer (0..1) até o preto.
    pub dark: f32,
    /// Clarear (0..1) até o branco.
    pub light: f32,
    /// Desfoque extra, em pixels da tela.
    pub blur: f32,
}

/// O item precisa de algum efeito de pixel?
pub fn active(it: &Item) -> bool {
    !it.color.is_identity()
        || it.filter.is_some_and(|(_, a)| a > 0.0)
        || it.lut.as_ref().is_some_and(|l| l.amount > 0.0)
        || it.chroma.is_some()
        || it.effects.iter().any(|e| !e.kind.is_motion() && e.amount > 0.0)
}

/// Maior intensidade (0..1) de um efeito no item.
pub fn amount(it: &Item, k: EffectKind) -> f32 {
    it.effects.iter().filter(|e| e.kind == k).map(|e| e.amount.clamp(0.0, 1.0)).fold(0.0, f32::max)
}

#[inline]
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[inline]
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k]
}

fn adjust(mut c: [f32; 3], a: &ColorAdjust) -> [f32; 3] {
    if a.exposure != 0.0 {
        let k = 2f32.powf(a.exposure * 1.5);
        c = c.map(|v| v * k);
    }
    if a.temperature != 0.0 {
        c[0] *= 1.0 + 0.18 * a.temperature;
        c[2] *= 1.0 - 0.18 * a.temperature;
    }
    if a.tint != 0.0 {
        // positivo = magenta
        c[1] *= 1.0 - 0.14 * a.tint;
    }
    if a.contrast != 0.0 {
        let k = if a.contrast > 0.0 { 1.0 + a.contrast * 1.2 } else { 1.0 + a.contrast * 0.8 };
        c = c.map(|v| (v - 0.5) * k + 0.5);
    }
    if a.saturation != 0.0 || a.vibrance != 0.0 {
        let l = luma(c);
        let mx = c[0].max(c[1]).max(c[2]);
        let mn = c[0].min(c[1]).min(c[2]);
        let sat = (mx - mn).clamp(0.0, 1.0);
        let k = (1.0 + a.saturation) * (1.0 + a.vibrance * (1.0 - sat) * 1.2);
        c = c.map(|v| l + (v - l) * k.max(0.0));
    }
    c
}

fn filter(c: [f32; 3], f: Filter) -> [f32; 3] {
    let adj = |c, a: ColorAdjust| adjust(c, &a);
    let lift = |c: [f32; 3], lo: f32, hi: f32| c.map(|v| lo + v.clamp(0.0, 1.0) * (hi - lo));
    match f {
        Filter::Vivid => adj(c, ColorAdjust { saturation: 0.35, contrast: 0.15, vibrance: 0.2, ..Default::default() }),
        Filter::Warm => adj(c, ColorAdjust { temperature: 0.45, saturation: 0.1, exposure: 0.03, ..Default::default() }),
        Filter::Cool => adj(c, ColorAdjust { temperature: -0.45, tint: -0.1, ..Default::default() }),
        Filter::Vintage => {
            let s = sepia(c);
            let c = lerp3(c, s, 0.35);
            let c = adj(c, ColorAdjust { saturation: -0.15, temperature: 0.2, contrast: -0.1, ..Default::default() });
            lift(c, 0.08, 0.93)
        }
        Filter::Cinema => {
            let l = luma(c);
            let d = l - 0.5;
            let c = [c[0] + d * 0.16, c[1] + d * 0.02, c[2] - d * 0.16];
            adj(c, ColorAdjust { contrast: 0.18, saturation: -0.05, ..Default::default() })
        }
        Filter::Faded => lift(adj(c, ColorAdjust { saturation: -0.3, contrast: -0.15, ..Default::default() }), 0.1, 0.92),
        Filter::Noir => {
            let l = luma(c);
            adj([l, l, l], ColorAdjust { contrast: 0.45, exposure: -0.03, ..Default::default() })
        }
        Filter::Sunset => {
            let c = [c[0] * 1.1, c[1] * 0.98, c[2] * 0.82];
            adj(c, ColorAdjust { tint: 0.15, saturation: 0.1, ..Default::default() })
        }
        Filter::Matte => lift(adj(c, ColorAdjust { saturation: -0.1, contrast: -0.05, ..Default::default() }), 0.07, 0.94),
        Filter::Pastel => lift(adj(c, ColorAdjust { saturation: -0.35, exposure: 0.08, ..Default::default() }), 0.1, 1.0),
    }
}

fn sepia(c: [f32; 3]) -> [f32; 3] {
    [
        0.393 * c[0] + 0.769 * c[1] + 0.189 * c[2],
        0.349 * c[0] + 0.686 * c[1] + 0.168 * c[2],
        0.272 * c[0] + 0.534 * c[1] + 0.131 * c[2],
    ]
}

/// Cromas (Cb, Cr) de uma cor 0..1.
#[inline]
fn chroma(c: [f32; 3]) -> (f32, f32) {
    (-0.1146 * c[0] - 0.3854 * c[1] + 0.5 * c[2], 0.5 * c[0] - 0.4542 * c[1] - 0.0458 * c[2])
}

/// Alfa (0..1) e cor sem o reflexo da cor-chave.
fn key(c: [f32; 3], k: &ChromaKey) -> ([f32; 3], f32) {
    let kc = [k.color[0] as f32 / 255.0, k.color[1] as f32 / 255.0, k.color[2] as f32 / 255.0];
    let (kb, kr) = chroma(kc);
    let (cb, cr) = chroma(c);
    // distância de croma normalizada (0 = mesma cor; ~1 = muito diferente)
    let d = (((cb - kb).powi(2) + (cr - kr).powi(2)).sqrt() / 0.5).min(1.5);
    let thr = k.threshold.clamp(0.0, 1.0) * 0.8;
    let a = smoothstep(thr, thr + k.smooth.clamp(0.001, 1.0) * 0.6 + 0.01, d);
    let mut out = c;
    if k.spill {
        // tira o tom da cor-chave das bordas e reflexos
        let s = 1.0 - smoothstep(thr, thr + 0.35, d);
        if s > 0.0 {
            let l = luma(c);
            out = lerp3(c, [l, l, l], s * 0.85);
        }
    }
    (out, a)
}

/// Executa `f(linha, y)` em paralelo sobre as linhas de `px` (`w` pixels por linha).
fn par_rows(px: &mut [u8], w: usize, f: impl Fn(&mut [u8], usize) + Sync) {
    let rb = w * 4;
    if rb == 0 {
        return;
    }
    let h = px.len() / rb;
    let threads = if w * h > 40_000 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8) } else { 1 };
    let per = h.div_ceil(threads).max(1);
    if threads <= 1 {
        for (y, row) in px.chunks_mut(rb).enumerate() {
            f(row, y);
        }
        return;
    }
    std::thread::scope(|sc| {
        for (i, chunk) in px.chunks_mut(per * rb).enumerate() {
            let f = &f;
            sc.spawn(move || {
                for (j, row) in chunk.chunks_mut(rb).enumerate() {
                    f(row, i * per + j);
                }
            });
        }
    });
}

#[inline]
fn hash(x: u32, y: u32, s: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ s.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0xffff) as f32 / 65535.0
}

/// Aplica os efeitos do item. `t` é o tempo dentro do item (µs) e
/// `px_per_screen` quantos pixels da imagem cabem num pixel da tela.
pub fn apply(img: &Frame, it: &Item, t: i64, lut: Option<&Lut3>, ex: Extra, px_per_screen: f32, screen_short: f32) -> Frame {
    let mut f = img.clone();
    let (w, h) = (f.w as usize, f.h as usize);
    if w == 0 || h == 0 {
        return f;
    }
    let amount = |k: EffectKind| it.effects.iter().filter(|e| e.kind == k).map(|e| e.amount.clamp(0.0, 1.0)).fold(0.0, f32::max);
    let scr = |v: f32| v * screen_short * px_per_screen;

    // 1) efeitos espaciais antes da cor
    let glitch = amount(EffectKind::Glitch);
    let vhs = amount(EffectKind::Vhs);
    if glitch > 0.0 {
        glitch_rows(&mut f, glitch, t, scr(1.0));
    }
    if vhs > 0.0 {
        chroma_shift(&mut f, (scr(0.006) * vhs).round() as i64);
    }
    let blur_r = scr(0.05) * amount(EffectKind::Blur) + ex.blur * px_per_screen;
    if blur_r >= 0.5 {
        f = soft_blur(&f, blur_r);
    }

    // 2) cor, pixel a pixel
    let adj = it.color;
    let filt = it.filter.filter(|(_, a)| *a > 0.0);
    let lut_k = it.lut.as_ref().map(|l| l.amount.clamp(0.0, 1.0)).unwrap_or(0.0);
    let ck = it.chroma;
    let bw = amount(EffectKind::BlackWhite);
    let sep = amount(EffectKind::Sepia);
    let vig = amount(EffectKind::Vignette);
    let frame_no = (t / 41_667).max(0) as u32;
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let line_h = scr(0.004).max(1.0);
    par_rows(&mut f.px, w, |row, y| {
        for x in 0..w {
            let p = &mut row[x * 4..x * 4 + 4];
            if p[3] == 0 {
                continue;
            }
            let mut c = [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0];
            let mut a = p[3] as f32 / 255.0;
            if let Some(k) = &ck {
                let (cc, ka) = key(c, k);
                c = cc;
                a *= ka;
                if a <= 0.0 {
                    p[3] = 0;
                    continue;
                }
            }
            if !adj.is_identity() {
                c = adjust(c, &adj);
            }
            if let Some((fl, k)) = filt {
                let cl = c.map(|v| v.clamp(0.0, 1.0));
                c = lerp3(c, filter(cl, fl), k.clamp(0.0, 1.0));
            }
            if lut_k > 0.0 {
                if let Some(l) = lut {
                    let cl = c.map(|v| v.clamp(0.0, 1.0));
                    c = lerp3(c, l.sample(cl), lut_k);
                }
            }
            if bw > 0.0 {
                let l = luma(c);
                c = lerp3(c, [l, l, l], bw);
            }
            if sep > 0.0 {
                c = lerp3(c, sepia(c.map(|v| v.clamp(0.0, 1.0))), sep);
            }
            if vhs > 0.0 {
                let l = luma(c);
                c = lerp3(c, [l, l, l], 0.25 * vhs);
                c = [c[0] * (1.0 + 0.05 * vhs), c[1], c[2] * (1.0 + 0.08 * vhs)];
                // linhas de varredura e chuvisco
                let line = ((y as f32 / line_h) as u32) % 2 == 0;
                let k = if line { 1.0 - 0.12 * vhs } else { 1.0 };
                let n = (hash(x as u32, y as u32, frame_no) - 0.5) * 0.12 * vhs;
                c = c.map(|v| v * k + n);
                // lavado: pretos levantados
                c = c.map(|v| 0.06 * vhs + v * (1.0 - 0.1 * vhs));
            }
            if vig > 0.0 {
                let dx = (x as f32 + 0.5 - cx) / cx;
                let dy = (y as f32 + 0.5 - cy) / cy;
                let d = (dx * dx + dy * dy).sqrt() / std::f32::consts::SQRT_2;
                let k = 1.0 - vig * 0.85 * smoothstep(0.35, 1.0, d);
                c = c.map(|v| v * k);
            }
            if ex.dark > 0.0 {
                c = c.map(|v| v * (1.0 - ex.dark));
            }
            if ex.light > 0.0 {
                c = c.map(|v| v + (1.0 - v) * ex.light);
            }
            p[0] = (c[0] * 255.0).round().clamp(0.0, 255.0) as u8;
            p[1] = (c[1] * 255.0).round().clamp(0.0, 255.0) as u8;
            p[2] = (c[2] * 255.0).round().clamp(0.0, 255.0) as u8;
            p[3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    });

    // 3) brilho: realces desfocados somados por "clarear"
    let glow = amount(EffectKind::Glow);
    if glow > 0.0 {
        let mut bright = f.clone();
        for p in bright.px.chunks_mut(4) {
            let l = luma([p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]);
            let k = smoothstep(0.55, 0.9, l);
            for c in &mut p[..3] {
                *c = (*c as f32 * k) as u8;
            }
        }
        let bright = soft_blur(&bright, scr(0.03).max(2.0));
        let k = glow * 1.3;
        for (o, b) in f.px.chunks_mut(4).zip(bright.px.chunks(4)) {
            for c in 0..3 {
                let (a, s) = (o[c] as f32 / 255.0, (b[c] as f32 / 255.0 * k).min(1.0));
                o[c] = ((1.0 - (1.0 - a) * (1.0 - s)) * 255.0).round() as u8;
            }
        }
    }
    f
}

/// Desloca o vermelho para um lado e o azul para o outro.
fn chroma_shift(f: &mut Frame, d: i64) {
    if d == 0 {
        return;
    }
    let w = f.w as i64;
    let src = f.px.clone();
    par_rows(&mut f.px, w as usize, |row, y| {
        let base = y * w as usize * 4;
        for x in 0..w {
            let r = (x - d).clamp(0, w - 1) as usize;
            let b = (x + d).clamp(0, w - 1) as usize;
            row[x as usize * 4] = src[base + r * 4];
            row[x as usize * 4 + 2] = src[base + b * 4 + 2];
        }
    });
}

/// Faixas horizontais deslocadas e separação de cores (muda a cada ~3 quadros).
fn glitch_rows(f: &mut Frame, amount: f32, t: i64, screen_px: f32) {
    let (w, h) = (f.w as i64, f.h as i64);
    let seed = (t / 120_000).max(0) as u32;
    // em parte do tempo a imagem fica limpa
    if hash(seed, 7, 99) > 0.35 + amount * 0.6 {
        return;
    }
    let src = f.px.clone();
    let bands = (3.0 + amount * 9.0) as u32;
    let max_shift = (screen_px * 0.08 * amount).max(2.0);
    let mut shifts = vec![0i64; h as usize];
    let mut split = vec![0i64; h as usize];
    for b in 0..bands {
        let y0 = (hash(b, seed, 1) * h as f32) as i64;
        let bh = ((hash(b, seed, 2) * 0.08 + 0.01) * h as f32) as i64;
        let s = ((hash(b, seed, 3) - 0.5) * 2.0 * max_shift) as i64;
        for y in y0..(y0 + bh).min(h) {
            shifts[y as usize] = s;
            split[y as usize] = (s / 3).abs().max(1);
        }
    }
    par_rows(&mut f.px, w as usize, |row, y| {
        let (s, sp) = (shifts[y], split[y]);
        if s == 0 {
            return;
        }
        let base = y * w as usize * 4;
        for x in 0..w {
            let at = |xx: i64, c: usize| src[base + (xx.rem_euclid(w)) as usize * 4 + c];
            let o = &mut row[x as usize * 4..x as usize * 4 + 4];
            o[0] = at(x - s - sp, 0);
            o[1] = at(x - s, 1);
            o[2] = at(x - s + sp, 2);
            o[3] = at(x - s, 3);
        }
    });
}

/// Desfoque rápido de raio `r` (pixels): reduz pela metade algumas vezes,
/// desfoca a caixa e amplia de volta. Respeita a transparência.
pub fn soft_blur(f: &Frame, r: f32) -> Frame {
    if r < 0.5 || f.w < 2 || f.h < 2 {
        return f.clone();
    }
    // pré-multiplica (bordas transparentes não escurecem)
    let mut work: Vec<f32> = Vec::with_capacity(f.px.len());
    for p in f.px.chunks(4) {
        let a = p[3] as f32 / 255.0;
        work.extend_from_slice(&[p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, p[3] as f32]);
    }
    let (mut w, mut h) = (f.w as usize, f.h as usize);
    let mut r = r;
    while r > 4.0 && w > 8 && h > 8 {
        let (nw, nh) = (w / 2, h / 2);
        let mut o = vec![0f32; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let s = |xx: usize, yy: usize| work[(yy * w + xx) * 4 + c];
                    o[(y * nw + x) * 4 + c] = (s(2 * x, 2 * y) + s(2 * x + 1, 2 * y) + s(2 * x, 2 * y + 1) + s(2 * x + 1, 2 * y + 1)) * 0.25;
                }
            }
        }
        work = o;
        w = nw;
        h = nh;
        r /= 2.0;
    }
    let ri = r.round().max(1.0) as i64;
    let n = (2 * ri + 1) as f32;
    let mut tmp = vec![0f32; work.len()];
    for _ in 0..3 {
        for y in 0..h {
            for c in 0..4 {
                let get = |x: i64| work[(y * w + x.clamp(0, w as i64 - 1) as usize) * 4 + c];
                let mut acc: f32 = (-ri..=ri).map(get).sum();
                for x in 0..w {
                    tmp[(y * w + x) * 4 + c] = acc / n;
                    acc += get(x as i64 + ri + 1) - get(x as i64 - ri);
                }
            }
        }
        for x in 0..w {
            for c in 0..4 {
                let get = |y: i64| tmp[(y.clamp(0, h as i64 - 1) as usize * w + x) * 4 + c];
                let mut acc: f32 = (-ri..=ri).map(get).sum();
                for y in 0..h {
                    work[(y * w + x) * 4 + c] = acc / n;
                    acc += get(y as i64 + ri + 1) - get(y as i64 - ri);
                }
            }
        }
    }
    // amplia de volta (bilinear) e desfaz a pré-multiplicação
    let mut out = Frame::new(f.w, f.h);
    let (sx, sy) = (w as f32 / f.w as f32, h as f32 / f.h as f32);
    let ow = f.w as usize;
    par_rows(&mut out.px, ow, |row, y| {
        let v = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (h - 1) as f32);
        let y0 = v.floor() as usize;
        let y1 = (y0 + 1).min(h - 1);
        let fy = v - y0 as f32;
        for x in 0..ow {
            let u = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (w - 1) as f32);
            let x0 = u.floor() as usize;
            let x1 = (x0 + 1).min(w - 1);
            let fx = u - x0 as f32;
            let mut px = [0f32; 4];
            for (c, pc) in px.iter_mut().enumerate() {
                let s = |xx: usize, yy: usize| work[(yy * w + xx) * 4 + c];
                *pc = (s(x0, y0) * (1.0 - fx) + s(x1, y0) * fx) * (1.0 - fy) + (s(x0, y1) * (1.0 - fx) + s(x1, y1) * fx) * fy;
            }
            let a = px[3] / 255.0;
            let o = &mut row[x * 4..x * 4 + 4];
            if a > 0.0 {
                for c in 0..3 {
                    o[c] = (px[c] / a).round().clamp(0.0, 255.0) as u8;
                }
            }
            o[3] = px[3].round().clamp(0.0, 255.0) as u8;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vedit::project::{Effect, ItemKind};

    fn item() -> Item {
        Item::new(1, 0, ItemKind::Image { asset: 1, duration: 1_000_000 })
    }

    #[test]
    fn identity_and_color() {
        let it = item();
        assert!(!active(&it));
        let img = Frame::filled(4, 4, [100, 150, 200, 255]);
        let same = apply(&img, &it, 0, None, Extra::default(), 1.0, 4.0);
        assert_eq!(same.px, img.px);
        let mut it2 = item();
        it2.effects.push(Effect { kind: EffectKind::BlackWhite, amount: 1.0 });
        let g = apply(&img, &it2, 0, None, Extra::default(), 1.0, 4.0);
        assert!(g.px[0] == g.px[1] && g.px[1] == g.px[2]);
        let mut it3 = item();
        it3.color.exposure = 0.5;
        let b = apply(&img, &it3, 0, None, Extra::default(), 1.0, 4.0);
        assert!(b.px[0] > 100);
        let d = apply(&img, &item(), 0, None, Extra { dark: 1.0, ..Default::default() }, 1.0, 4.0);
        assert_eq!(&d.px[..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn chroma_key_removes_green() {
        let mut it = item();
        it.chroma = Some(ChromaKey::default());
        let mut img = Frame::filled(2, 1, [0, 177, 64, 255]);
        img.px[4..8].copy_from_slice(&[220, 80, 60, 255]);
        let o = apply(&img, &it, 0, None, Extra::default(), 1.0, 2.0);
        assert_eq!(o.px[3], 0);
        assert!(o.px[7] > 250);
    }

    #[test]
    fn cube_lut() {
        // LUT que inverte as cores
        let mut s = String::from("TITLE \"inv\"\nLUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    s += &format!("{} {} {}\n", 1 - r, 1 - g, 1 - b);
                }
            }
        }
        let l = Lut3::parse(&s).unwrap();
        let o = l.sample([0.25, 0.5, 1.0]);
        assert!((o[0] - 0.75).abs() < 1e-4 && (o[1] - 0.5).abs() < 1e-4 && o[2].abs() < 1e-4);
        assert!(Lut3::parse("LUT_3D_SIZE 2\n0 0 0\n").is_err());
    }

    #[test]
    fn blur_keeps_size_and_spreads() {
        let mut f = Frame::filled(64, 64, [0, 0, 0, 0]);
        for y in 28..36 {
            for x in 28..36 {
                f.px[(y * 64 + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let b = soft_blur(&f, 10.0);
        assert_eq!((b.w, b.h), (64, 64));
        // a cor continua branca onde há alfa (sem halo escuro)
        let i = (32 * 64 + 20) * 4;
        assert!(b.px[i + 3] > 0 && b.px[i] > 240, "{:?}", &b.px[i..i + 4]);
        assert!(b.px[(32 * 64 + 32) * 4 + 3] < 255);
    }
}
