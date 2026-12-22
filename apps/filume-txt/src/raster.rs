//! Desenha a saída da egui com o processador, sem placa de vídeo: textos e
//! interfaces são quase só retângulos e letras já prontas no atlas, então sai
//! mais barato que carregar o driver da placa. As cores são misturadas no
//! espaço gama com alfa pré-multiplicado, como no egui_glow.

use egui::epaint::{ClippedPrimitive, ImageData, Mesh, Primitive, Vertex};
use egui::{Color32, Rect, TextureId, TexturesDelta};
use std::collections::HashMap;

struct Texture {
    w: usize,
    h: usize,
    px: Vec<Color32>,
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Texture>,
}

/// Faixa de linhas de um quadro (cada linha de execução cuida de uma).
struct Band<'a> {
    px: &'a mut [u32],
    w: usize,
    y0: usize,
    y1: usize,
}

#[derive(Clone, Copy)]
struct Clip {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

#[inline]
fn pack(c: Color32) -> u32 {
    (c.r() as u32) << 16 | (c.g() as u32) << 8 | c.b() as u32
}

/// x/255 arredondado, para x até 255*255.
#[inline]
fn div255(x: u32) -> u32 {
    (x + 128 + ((x + 128) >> 8)) >> 8
}

#[inline]
fn blend(dst: &mut u32, s: Color32) {
    let a = s.a() as u32;
    if a == 255 {
        *dst = pack(s);
        return;
    }
    if s == Color32::TRANSPARENT {
        return;
    }
    let k = 255 - a;
    let ch = |sh: u32, v: u8| (div255((*dst >> sh & 255) * k) + v as u32).min(255) << sh;
    *dst = ch(16, s.r()) | ch(8, s.g()) | ch(0, s.b());
}

#[inline]
fn mul(a: Color32, b: Color32) -> Color32 {
    let m = |x: u8, y: u8| div255(x as u32 * y as u32) as u8;
    Color32::from_rgba_premultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}

impl Texture {
    #[inline]
    fn at(&self, x: i32, y: i32) -> Color32 {
        self.px[y.clamp(0, self.h as i32 - 1) as usize * self.w + x.clamp(0, self.w as i32 - 1) as usize]
    }
    /// Bilinear; `u` e `v` em pixels da textura.
    fn sample(&self, u: f32, v: f32) -> Color32 {
        let (u, v) = (u - 0.5, v - 0.5);
        let (x, y) = (u.floor(), v.floor());
        let (fx, fy) = (u - x, v - y);
        let (x, y) = (x as i32, y as i32);
        let c = [self.at(x, y), self.at(x + 1, y), self.at(x, y + 1), self.at(x + 1, y + 1)];
        let w = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
        let ch = |i: usize| (0..4).map(|k| c[k].to_array()[i] as f32 * w[k]).sum::<f32>().round() as u8;
        Color32::from_rgba_premultiplied(ch(0), ch(1), ch(2), ch(3))
    }
}

/// Pixels cujo centro cai em [a, b).
#[inline]
fn span(a: f32, b: f32) -> (i32, i32) {
    ((a - 0.5).ceil() as i32, (b - 0.5).ceil() as i32)
}

impl Band<'_> {
    #[inline]
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let r = (y as usize - self.y0) * self.w;
        &mut self.px[r + x0 as usize..r + x1 as usize]
    }

    fn mesh(&mut self, m: &Mesh, t: &Texture, clip: Clip, ppp: f32) {
        let clip = Clip { y0: clip.y0.max(self.y0 as i32), y1: clip.y1.min(self.y1 as i32), ..clip };
        if clip.x0 >= clip.x1 || clip.y0 >= clip.y1 {
            return;
        }
        let v = |i: u32| {
            let mut v = m.vertices[i as usize];
            v.pos = (v.pos.to_vec2() * ppp).to_pos2();
            v
        };
        let ix = &m.indices;
        let mut i = 0;
        while i + 3 <= ix.len() {
            let tri = [v(ix[i]), v(ix[i + 1]), v(ix[i + 2])];
            if i + 6 <= ix.len() && ix[i + 3] == ix[i + 2] && ix[i + 4] == ix[i + 1] {
                let d = v(ix[i + 5]);
                if self.quad(&tri, &d, t, clip) {
                    i += 6;
                    continue;
                }
            }
            self.triangle(&tri, t, clip);
            i += 3;
        }
    }

    /// Letra ou retângulo alinhado aos eixos, de cor única.
    fn quad(&mut self, [a, b, c]: &[Vertex; 3], d: &Vertex, t: &Texture, clip: Clip) -> bool {
        let aligned = a.pos.y == b.pos.y && a.pos.x == c.pos.x && d.pos.x == b.pos.x && d.pos.y == c.pos.y;
        let flat = a.color == b.color && a.color == c.color && a.color == d.color;
        if !aligned || !flat || a.pos.x > d.pos.x || a.pos.y > d.pos.y {
            return false;
        }
        let (x0, x1) = span(a.pos.x, d.pos.x);
        let (y0, y1) = span(a.pos.y, d.pos.y);
        let (x0, x1, y0, y1) = (x0.max(clip.x0), x1.min(clip.x1), y0.max(clip.y0), y1.min(clip.y1));
        if x0 >= x1 || y0 >= y1 {
            return true;
        }
        let color = a.color;
        if a.uv == d.uv {
            let s = mul(t.sample(a.uv.x * t.w as f32, a.uv.y * t.h as f32), color);
            for y in y0..y1 {
                fill(self.row(y, x0, x1), s);
            }
            return true;
        }
        let (u0, v0) = (a.uv.x * t.w as f32, a.uv.y * t.h as f32);
        let du = (d.uv.x * t.w as f32 - u0) / (d.pos.x - a.pos.x);
        let dv = (d.uv.y * t.h as f32 - v0) / (d.pos.y - a.pos.y);
        let fu = u0 + (0.5 - a.pos.x) * du;
        let fv = v0 + (0.5 - a.pos.y) * dv;
        // letra no tamanho do atlas e no lugar exato: cópia direta
        let near = |x: f32| (x - x.round()).abs() < 0.02;
        let direct = (du - 1.0).abs() < 1e-3 && (dv - 1.0).abs() < 1e-3 && near(fu - 0.5) && near(fv - 0.5);
        for y in y0..y1 {
            let tv = fv + y as f32 * dv;
            if direct {
                let ty = tv.floor() as i32;
                let tx = (fu + x0 as f32 * du).floor() as i32;
                if ty >= 0 && ty < t.h as i32 && tx >= 0 && tx as usize + (x1 - x0) as usize <= t.w {
                    let from = ty as usize * t.w + tx as usize;
                    let src = &t.px[from..from + (x1 - x0) as usize];
                    for (p, s) in self.row(y, x0, x1).iter_mut().zip(src) {
                        if *s != Color32::TRANSPARENT {
                            blend(p, mul(*s, color));
                        }
                    }
                    continue;
                }
            }
            for (k, p) in self.row(y, x0, x1).iter_mut().enumerate() {
                blend(p, mul(t.sample(fu + (x0 + k as i32) as f32 * du, tv), color));
            }
        }
        true
    }

    fn triangle(&mut self, v: &[Vertex; 3], t: &Texture, clip: Clip) {
        let [a, b, c] = v;
        let (ab, ac) = (b.pos - a.pos, c.pos - a.pos);
        let area = ab.x * ac.y - ab.y * ac.x;
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let min = a.pos.y.min(b.pos.y).min(c.pos.y);
        let max = a.pos.y.max(b.pos.y).max(c.pos.y);
        let (y0, y1) = span(min, max);
        let (y0, y1) = (y0.max(clip.y0), y1.min(clip.y1));
        if y0 >= y1 {
            return;
        }
        let same_uv = a.uv == b.uv && a.uv == c.uv;
        let texel = if same_uv { t.sample(a.uv.x * t.w as f32, a.uv.y * t.h as f32) } else { Color32::WHITE };
        let flat = a.color == b.color && a.color == c.color;
        let solid = mul(texel, a.color);
        for y in y0..y1 {
            let cy = y as f32 + 0.5;
            let (mut l, mut r) = (f32::MAX, f32::MIN);
            for (p, q) in [(a, b), (b, c), (c, a)] {
                // mesma ordem nos dois triângulos que dividem a aresta: sem frestas nem sobras
                let (p, q) = if (p.pos.y, p.pos.x) <= (q.pos.y, q.pos.x) { (p.pos, q.pos) } else { (q.pos, p.pos) };
                if p.y <= cy && cy < q.y {
                    let x = p.x + (cy - p.y) * (q.x - p.x) / (q.y - p.y);
                    l = l.min(x);
                    r = r.max(x);
                }
            }
            if l > r {
                continue;
            }
            let (x0, x1) = span(l, r);
            let (x0, x1) = (x0.max(clip.x0), x1.min(clip.x1));
            if x0 >= x1 {
                continue;
            }
            if same_uv && flat {
                fill(self.row(y, x0, x1), solid);
                continue;
            }
            for (k, p) in self.row(y, x0, x1).iter_mut().enumerate() {
                let d = egui::vec2((x0 + k as i32) as f32 + 0.5 - a.pos.x, cy - a.pos.y);
                let wb = ((d.x * ac.y - d.y * ac.x) / area).clamp(0.0, 1.0);
                let wc = ((ab.x * d.y - ab.y * d.x) / area).clamp(0.0, 1.0 - wb);
                let wa = 1.0 - wb - wc;
                let color = if flat {
                    a.color
                } else {
                    let (ca, cb, cc) = (a.color.to_array(), b.color.to_array(), c.color.to_array());
                    let ch = |i: usize| (ca[i] as f32 * wa + cb[i] as f32 * wb + cc[i] as f32 * wc + 0.5) as u8;
                    Color32::from_rgba_premultiplied(ch(0), ch(1), ch(2), ch(3))
                };
                let tx = if same_uv {
                    texel
                } else {
                    t.sample((a.uv.x * wa + b.uv.x * wb + c.uv.x * wc) * t.w as f32, (a.uv.y * wa + b.uv.y * wb + c.uv.y * wc) * t.h as f32)
                };
                blend(p, mul(tx, color));
            }
        }
    }
}

fn fill(row: &mut [u32], c: Color32) {
    if c.a() == 255 {
        row.fill(pack(c));
    } else if c != Color32::TRANSPARENT {
        row.iter_mut().for_each(|p| blend(p, c));
    }
}

impl Raster {
    /// Antes de desenhar: texturas novas ou alteradas.
    pub fn update(&mut self, d: &TexturesDelta) {
        for (id, delta) in &d.set {
            let ImageData::Color(img) = &delta.image;
            let [w, h] = img.size;
            match delta.pos {
                None => {
                    self.textures.insert(*id, Texture { w, h, px: img.pixels.clone() });
                }
                Some([x, y]) => {
                    let Some(t) = self.textures.get_mut(id) else { continue };
                    for r in 0..h {
                        let to = (y + r) * t.w + x;
                        t.px[to..to + w].copy_from_slice(&img.pixels[r * w..(r + 1) * w]);
                    }
                }
            }
        }
    }

    /// Depois de desenhar: texturas que a egui dispensou.
    pub fn free(&mut self, d: &TexturesDelta) {
        for id in &d.free {
            self.textures.remove(id);
        }
    }

    pub fn paint(&self, px: &mut [u32], w: usize, h: usize, ppp: f32, bg: Color32, prims: &[ClippedPrimitive]) {
        if w == 0 || h == 0 {
            return;
        }
        let cores = cores();
        // janela pequena: abrir linhas de execução custaria mais que desenhar
        let n = if w * h < 600_000 { 1 } else { cores.clamp(1, 6) };
        let rows = h.div_ceil(n);
        let work = |i: usize, part: &mut [u32]| {
            let y0 = i * rows;
            let mut b = Band { y1: y0 + part.len() / w, px: part, w, y0 };
            b.px.fill(pack(bg));
            for p in prims {
                let Primitive::Mesh(m) = &p.primitive else { continue };
                let Some(t) = self.textures.get(&m.texture_id) else { continue };
                b.mesh(m, t, clip_px(p.clip_rect, ppp, w, h), ppp);
            }
        };
        std::thread::scope(|s| {
            let mut parts = px[..w * h].chunks_mut(rows * w).enumerate();
            let first = parts.next();
            for (i, part) in parts {
                s.spawn(move || work(i, part));
            }
            if let Some((i, part)) = first {
                work(i, part);
            }
        });
    }
}

fn clip_px(r: Rect, ppp: f32, w: usize, h: usize) -> Clip {
    let f = |v: f32, max: usize| (v * ppp).round().clamp(0.0, max as f32) as i32;
    Clip { x0: f(r.min.x, w), y0: f(r.min.y, h), x1: f(r.max.x, w), y1: f(r.max.y, h) }
}

/// Perguntar ao sistema a cada quadro custa mais que desenhar pouca coisa.
fn cores() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2, Shape, Stroke};

    fn white() -> Raster {
        let mut r = Raster::default();
        r.textures.insert(TextureId::default(), Texture { w: 1, h: 1, px: vec![Color32::WHITE] });
        r
    }

    fn draw(r: &Raster, meshes: Vec<Mesh>, w: usize, h: usize) -> Vec<u32> {
        let p: Vec<_> = meshes.into_iter().map(|m| ClippedPrimitive { clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(w as f32, h as f32)), primitive: Primitive::Mesh(m) }).collect();
        let mut px = vec![0; w * h];
        r.paint(&mut px, w, h, 1.0, Color32::BLACK, &p);
        px
    }

    #[test]
    fn shared_edges_paint_once() {
        // leque em volta de um ponto torto, meio transparente: cada pixel uma vez só
        let mut m = Mesh::default();
        let c = Color32::from_rgba_premultiplied(100, 0, 0, 128);
        m.colored_vertex(pos2(13.3, 17.7), c);
        for p in [pos2(0.0, 0.0), pos2(40.0, 0.0), pos2(40.0, 40.0), pos2(0.0, 40.0)] {
            m.colored_vertex(p, c);
        }
        for i in 0..4 {
            m.add_triangle(0, 1 + i, 1 + (i + 1) % 4);
        }
        assert!(draw(&white(), vec![m], 40, 40).iter().all(|p| *p == 100 << 16));
    }

    #[test]
    fn rect_covers_exact_pixels_and_clips() {
        let mut m = Mesh::default();
        m.add_colored_rect(Rect::from_min_max(pos2(2.0, 3.0), pos2(5.0, 9.0)), Color32::WHITE);
        m.add_colored_rect(Rect::from_min_max(pos2(8.0, -5.0), pos2(50.0, 2.0)), Color32::GREEN);
        let px = draw(&white(), vec![m], 10, 10);
        assert_eq!(px.iter().filter(|p| **p == 0xFF_FFFF).count(), 18);
        assert_eq!(px.iter().filter(|p| **p == 0x00_FF00).count(), 4);
        assert_eq!(px[3 * 10 + 2], 0xFF_FFFF);
        assert_eq!(px[3 * 10 + 5], 0);
    }

    #[test]
    fn bands_match_single_thread() {
        // o mesmo desenho numa janela grande (várias faixas) e num recorte pequeno
        let ctx = egui::Context::default();
        let mut f = egui::FontDefinitions::empty();
        f.font_data.insert("a".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../../assets/fonts/Inter-Regular.otf"))));
        for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            f.families.insert(fam, vec!["a".into()]);
        }
        ctx.set_fonts(f);
        let input = |w: f32, h: f32| egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))), ..Default::default() };
        let mut r = Raster::default();
        let mut go = |w: usize, h: usize| {
            let out = ctx.run(input(w as f32, h as f32), |ctx| {
                let p = ctx.layer_painter(egui::LayerId::background());
                for i in 0..60 {
                    p.text(pos2(4.0, i as f32 * 18.0), egui::Align2::LEFT_TOP, "Ação, texto e números 0123456789 ".repeat(6), egui::FontId::proportional(14.0), Color32::WHITE);
                }
                p.add(Shape::circle_stroke(pos2(300.0, 200.0), 90.5, Stroke::new(3.0_f32, Color32::RED)));
            });
            r.update(&out.textures_delta);
            let prims = ctx.tessellate(out.shapes, 1.0);
            let mut px = vec![0; w * h];
            let t = std::time::Instant::now();
            r.paint(&mut px, w, h, 1.0, Color32::BLACK, &prims);
            eprintln!("{w}x{h}: {:.2} ms", t.elapsed().as_secs_f64() * 1e3);
            px
        };
        let big = go(3840, 2160);
        let small = go(700, 500);
        assert!(small.iter().filter(|p| **p != 0).count() > 20_000);
        for y in 0..500 {
            assert!(big[y * 3840..y * 3840 + 700] == small[y * 700..(y + 1) * 700], "linha {y}");
        }
    }
}
