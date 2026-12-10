//! Compositor do editor: monta o quadro da timeline num instante. O mesmo
//! código serve a prévia (tamanho da janela) e a exportação (tamanho final),
//! então os dois mostram exatamente a mesma imagem.

use super::media::{Frame, Reader};
use super::project::{Asset, AssetKind, Background, Fit, Item, ItemKind, Project};
use super::text;
use std::collections::HashMap;
use std::sync::Arc;

/// Leitores e imagens em uso (um leitor por item, para trechos do mesmo
/// arquivo não ficarem buscando um no lugar do outro).
pub struct Sources {
    readers: HashMap<u64, (Reader, u64)>,
    failed: HashMap<u64, String>,
    images: HashMap<u64, Arc<Frame>>,
    scaled: HashMap<(u64, u32, u32), Arc<Frame>>,
    texts: HashMap<String, (Arc<Frame>, u64)>,
    tick: u64,
    /// Escala bicúbica (exportação).
    pub hq: bool,
}

impl Sources {
    pub fn new(hq: bool) -> Sources {
        Sources {
            readers: HashMap::new(),
            failed: HashMap::new(),
            images: HashMap::new(),
            scaled: HashMap::new(),
            texts: HashMap::new(),
            tick: 0,
            hq,
        }
    }

    /// Erros de leitura por arquivo (para avisar na interface).
    pub fn errors(&self) -> Vec<(u64, String)> {
        self.failed.iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    fn video(&mut self, item: &Item, asset: &Asset, t_src: i64, max_w: u32, max_h: u32) -> Option<Frame> {
        if asset.missing || self.failed.contains_key(&asset.id) {
            return None;
        }
        let tick = self.tick;
        if !self.readers.contains_key(&item.id) {
            match Reader::open(&asset.path) {
                Ok(r) => {
                    self.readers.insert(item.id, (r, tick));
                }
                Err(e) => {
                    self.failed.insert(asset.id, e);
                    return None;
                }
            }
        }
        let (r, last) = self.readers.get_mut(&item.id)?;
        *last = tick;
        // o último quadro do arquivo às vezes termina um pouco antes da duração anunciada
        r.frame(t_src.clamp(0, (asset.duration - 1).max(0)), max_w, max_h, self.hq).ok().map(|(f, _)| f)
    }

    fn image(&mut self, asset: &Asset, max_w: u32, max_h: u32) -> Option<Arc<Frame>> {
        if asset.missing || self.failed.contains_key(&asset.id) {
            return None;
        }
        if !self.images.contains_key(&asset.id) {
            match crate::Image::load(&asset.path) {
                Ok(img) => {
                    let f = Frame { w: img.width(), h: img.height(), px: img.pixels().to_vec() };
                    self.images.insert(asset.id, Arc::new(f));
                }
                Err(e) => {
                    self.failed.insert(asset.id, e);
                    return None;
                }
            }
        }
        let full = self.images.get(&asset.id)?.clone();
        // reduz fotos grandes antes (amostrar direto uma imagem enorme serrilha)
        if full.w <= max_w.saturating_mul(2) && full.h <= max_h.saturating_mul(2) {
            return Some(full);
        }
        let key = (asset.id, max_w.next_power_of_two(), max_h.next_power_of_two());
        if let Some(s) = self.scaled.get(&key) {
            return Some(s.clone());
        }
        let mut f = (*full).clone();
        while f.w > max_w.saturating_mul(2) && f.h > max_h.saturating_mul(2) && f.w > 2 && f.h > 2 {
            f = halve(&f);
        }
        let f = Arc::new(f);
        self.scaled.insert(key, f.clone());
        Some(f)
    }

    fn text(&mut self, s: &str, style: &super::project::TextStyle, px: f32) -> Arc<Frame> {
        let k = text::key(s, style, px);
        let tick = self.tick;
        if let Some((f, last)) = self.texts.get_mut(&k) {
            *last = tick;
            return f.clone();
        }
        let f = Arc::new(text::render(s, style, px));
        self.texts.insert(k, (f.clone(), tick));
        f
    }

    /// Libera o que não foi usado nos últimos quadros.
    fn gc(&mut self) {
        let t = self.tick;
        self.readers.retain(|_, (_, last)| t - *last < 90);
        self.texts.retain(|_, (_, last)| t - *last < 300);
        if self.scaled.len() > 32 {
            self.scaled.clear();
        }
    }

    /// Esquece um arquivo (reapontado ou removido).
    pub fn forget(&mut self, asset: u64) {
        self.failed.remove(&asset);
        self.images.remove(&asset);
        self.scaled.retain(|k, _| k.0 != asset);
        self.readers.clear();
    }
}

pub fn halve_pub(f: &Frame) -> Frame {
    halve(f)
}

fn halve(f: &Frame) -> Frame {
    let (w, h) = ((f.w / 2).max(1), (f.h / 2).max(1));
    let mut o = Frame::new(w, h);
    let sw = f.w as usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let mut acc = [0u32; 4];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let sx = (2 * x + dx).min(f.w as usize - 1);
                let sy = (2 * y + dy).min(f.h as usize - 1);
                let i = (sy * sw + sx) * 4;
                for c in 0..4 {
                    acc[c] += f.px[i + c] as u32;
                }
            }
            let i = (y * w as usize + x) * 4;
            for c in 0..4 {
                o.px[i + c] = (acc[c] / 4) as u8;
            }
        }
    }
    o
}

/// Posição de uma camada na tela de saída.
#[derive(Clone, Copy, Debug)]
pub struct Geo {
    /// Centro (pixels da saída).
    pub cx: f32,
    pub cy: f32,
    /// Meia largura/altura da parte visível (recortada), antes de girar.
    pub hw: f32,
    pub hh: f32,
    /// Graus, horário.
    pub rot: f32,
    /// Recorte na imagem (0..1).
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Geo {
    /// Cantos na tela (para as alças da prévia).
    pub fn corners(&self) -> [(f32, f32); 4] {
        let (s, c) = self.rot.to_radians().sin_cos();
        let f = |lx: f32, ly: f32| (self.cx + lx * c - ly * s, self.cy + lx * s + ly * c);
        [f(-self.hw, -self.hh), f(self.hw, -self.hh), f(self.hw, self.hh), f(-self.hw, self.hh)]
    }
    /// O ponto (da tela) está dentro da camada?
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (s, c) = self.rot.to_radians().sin_cos();
        let (dx, dy) = (x - self.cx, y - self.cy);
        let lx = dx * c + dy * s;
        let ly = -dx * s + dy * c;
        lx.abs() <= self.hw && ly.abs() <= self.hh
    }
}

/// Tamanho natural de um item visual (pixels de origem) e se o tamanho
/// independe da tela (texto).
fn natural(p: &Project, it: &Item) -> Option<(f32, f32)> {
    match &it.kind {
        ItemKind::Media { asset, video: true, .. } | ItemKind::Image { asset, .. } => {
            let a = p.asset(*asset)?;
            (a.width > 0 && a.height > 0).then_some((a.width as f32, a.height as f32))
        }
        _ => None,
    }
}

/// Geometria de um item de vídeo/imagem numa saída de `w` × `h`. Para texto,
/// `text_size` é o tamanho da imagem do texto.
pub fn geometry(p: &Project, it: &Item, w: f32, h: f32, text_size: Option<(f32, f32)>) -> Option<Geo> {
    let tf = &it.tf;
    let cx = w / 2.0 + tf.x * w;
    let cy = h / 2.0 + tf.y * h;
    if let Some((tw, th)) = text_size {
        return Some(Geo {
            cx,
            cy,
            hw: tw / 2.0,
            hh: th / 2.0,
            rot: tf.rotation,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            flip_h: tf.flip_h,
            flip_v: tf.flip_v,
        });
    }
    let (nw, nh) = natural(p, it)?;
    let [l, t, r, b] = tf.crop.map(|c| c.clamp(0.0, 0.95));
    let (u0, v0, u1, v1) = (l, t, (1.0 - r).max(l + 0.01), (1.0 - b).max(t + 0.01));
    let (cw, ch) = (nw * (u1 - u0), nh * (v1 - v0));
    let k0 = match tf.fit {
        Fit::Fit => (w / cw).min(h / ch),
        Fit::Fill => (w / cw).max(h / ch),
    };
    let k = k0 * tf.scale.max(0.01);
    Some(Geo { cx, cy, hw: cw * k / 2.0, hh: ch * k / 2.0, rot: tf.rotation, u0, v0, u1, v1, flip_h: tf.flip_h, flip_v: tf.flip_v })
}

/// Geometria de um texto (o tamanho depende da fonte).
pub fn text_geometry(p: &Project, it: &Item, w: f32, h: f32) -> Option<Geo> {
    let ItemKind::Text { text, style, .. } = &it.kind else { return None };
    let px = style.size * h * it.tf.scale.max(0.01);
    let f = text::render(text, style, px);
    geometry(p, it, w, h, Some((f.w as f32, f.h as f32)))
}

/// Desenha `img` na saída (opaca), com alfa `opacity`.
pub fn draw(dst: &mut Frame, img: &Frame, g: &Geo, opacity: f32) {
    if img.w == 0 || img.h == 0 || opacity <= 0.0 || g.hw <= 0.0 || g.hh <= 0.0 {
        return;
    }
    let corners = g.corners();
    let minx = corners.iter().map(|c| c.0).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxx = corners.iter().map(|c| c.0).fold(f32::MIN, f32::max).ceil().min(dst.w as f32) as i64;
    let miny = corners.iter().map(|c| c.1).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxy = corners.iter().map(|c| c.1).fold(f32::MIN, f32::max).ceil().min(dst.h as f32) as i64;
    if minx >= maxx || miny >= maxy {
        return;
    }
    let (s, c) = g.rot.to_radians().sin_cos();
    let dw = dst.w as usize;
    let row_bytes = dw * 4;
    let (iw, ih) = (img.w as f32, img.h as f32);
    let rows = &mut dst.px[miny as usize * row_bytes..maxy as usize * row_bytes];
    let n_rows = (maxy - miny) as usize;
    let area = n_rows * (maxx - minx) as usize;
    let threads = if area > 60_000 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8) } else { 1 };
    let per = n_rows.div_ceil(threads).max(1);
    let op = opacity.clamp(0.0, 1.0);
    let work = |chunk: &mut [u8], y_start: usize| {
        let nr = chunk.len() / row_bytes;
        for ry in 0..nr {
            let py = (y_start + ry) as f32 + 0.5;
            let row = &mut chunk[ry * row_bytes..(ry + 1) * row_bytes];
            for px in minx..maxx {
                let dx = px as f32 + 0.5 - g.cx;
                let dy = py - g.cy;
                let lx = dx * c + dy * s;
                let ly = -dx * s + dy * c;
                // cobertura nas bordas (suaviza o serrilhado ao girar/escalar)
                let cov = (g.hw - lx.abs() + 0.5).clamp(0.0, 1.0) * (g.hh - ly.abs() + 0.5).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let mut fu = (lx / g.hw + 1.0) * 0.5;
                let mut fv = (ly / g.hh + 1.0) * 0.5;
                if g.flip_h {
                    fu = 1.0 - fu;
                }
                if g.flip_v {
                    fv = 1.0 - fv;
                }
                let u = (g.u0 + fu.clamp(0.0, 1.0) * (g.u1 - g.u0)) * iw - 0.5;
                let v = (g.v0 + fv.clamp(0.0, 1.0) * (g.v1 - g.v0)) * ih - 0.5;
                let sp = bilinear(img, u, v);
                let a = sp[3] / 255.0 * op * cov;
                if a <= 0.0 {
                    continue;
                }
                let o = &mut row[px as usize * 4..px as usize * 4 + 4];
                for k in 0..3 {
                    o[k] = (o[k] as f32 * (1.0 - a) + sp[k] * a).round().clamp(0.0, 255.0) as u8;
                }
                o[3] = 255;
            }
        }
    };
    if threads <= 1 {
        work(rows, miny as usize);
    } else {
        std::thread::scope(|sc| {
            for (i, chunk) in rows.chunks_mut(per * row_bytes).enumerate() {
                let y0 = miny as usize + i * per;
                let work = &work;
                sc.spawn(move || work(chunk, y0));
            }
        });
    }
}

#[inline]
fn bilinear(img: &Frame, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (img.w as i64, img.h as i64);
    let x0 = u.floor();
    let y0 = v.floor();
    let fx = u - x0;
    let fy = v - y0;
    let (x0, y0) = (x0 as i64, y0 as i64);
    let px = |x: i64, y: i64| {
        let i = ((y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) * 4) as usize;
        [img.px[i] as f32, img.px[i + 1] as f32, img.px[i + 2] as f32, img.px[i + 3] as f32]
    };
    let (a, b, c, d) = (px(x0, y0), px(x0 + 1, y0), px(x0, y0 + 1), px(x0 + 1, y0 + 1));
    let mut o = [0f32; 4];
    for k in 0..4 {
        // pondera pela opacidade (bordas de imagens com transparência não escurecem)
        o[k] = (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy;
    }
    o
}

/// Desfoque rápido (3 passadas de caixa) para o fundo desfocado.
fn blur(f: &mut Frame, r: usize) {
    let (w, h) = (f.w as usize, f.h as usize);
    if w < 2 || h < 2 || r == 0 {
        return;
    }
    let mut tmp = vec![0f32; w * h * 3];
    for _ in 0..3 {
        // horizontal
        for y in 0..h {
            for ch in 0..3 {
                let mut acc = 0f32;
                let get = |x: i64| f.px[(y * w + x.clamp(0, w as i64 - 1) as usize) * 4 + ch] as f32;
                for x in -(r as i64)..=(r as i64) {
                    acc += get(x);
                }
                for x in 0..w {
                    tmp[(y * w + x) * 3 + ch] = acc / (2 * r + 1) as f32;
                    acc += get(x as i64 + r as i64 + 1) - get(x as i64 - r as i64);
                }
            }
        }
        // vertical
        for x in 0..w {
            for ch in 0..3 {
                let mut acc = 0f32;
                let get = |y: i64| tmp[(y.clamp(0, h as i64 - 1) as usize * w + x) * 3 + ch];
                for y in -(r as i64)..=(r as i64) {
                    acc += get(y);
                }
                for y in 0..h {
                    f.px[(y * w + x) * 4 + ch] = (acc / (2 * r + 1) as f32).round() as u8;
                    acc += get(y as i64 + r as i64 + 1) - get(y as i64 - r as i64);
                }
            }
        }
    }
}

/// Itens visuais ativos em `t`, de baixo para cima.
pub fn visible_at(p: &Project, t: i64) -> Vec<&Item> {
    let mut v = Vec::new();
    for tr in p.tracks.iter().rev() {
        if tr.hidden {
            continue;
        }
        for it in &tr.items {
            if it.is_visual() && it.start <= t && t < it.end() {
                v.push(it);
            }
        }
    }
    v
}

/// Quadro da timeline no instante `t`, no tamanho `w` × `h`.
pub fn compose(p: &Project, t: i64, w: u32, h: u32, src: &mut Sources) -> Frame {
    src.tick += 1;
    let (wf, hf) = (w as f32, h as f32);
    let layers = visible_at(p, t);
    let mut out = match p.canvas.background {
        Background::Color(c) => Frame::filled(w, h, [c[0], c[1], c[2], 255]),
        Background::Blur => {
            let mut base = Frame::filled(w, h, [0, 0, 0, 255]);
            // o vídeo/foto de baixo, ampliado e desfocado
            if let Some(it) = layers.iter().find(|i| !matches!(i.kind, ItemKind::Text { .. })) {
                let (sw, sh) = ((w / 8).max(8), (h / 8).max(8));
                let mut small = Frame::filled(sw, sh, [0, 0, 0, 255]);
                let mut bg_item = (*it).clone();
                bg_item.tf = Default::default();
                bg_item.tf.fit = Fit::Fill;
                if let Some(g) = geometry(p, &bg_item, sw as f32, sh as f32, None) {
                    if let Some(img) = layer_image(p, it, t, &g, src) {
                        draw(&mut small, &img, &g, 1.0);
                        blur(&mut small, 2);
                        for px in small.px.chunks_mut(4) {
                            for c in &mut px[..3] {
                                *c = (*c as f32 * 0.7) as u8;
                            }
                        }
                        let full = Geo {
                            cx: wf / 2.0,
                            cy: hf / 2.0,
                            hw: wf / 2.0,
                            hh: hf / 2.0,
                            rot: 0.0,
                            u0: 0.0,
                            v0: 0.0,
                            u1: 1.0,
                            v1: 1.0,
                            flip_h: false,
                            flip_v: false,
                        };
                        draw(&mut base, &small, &full, 1.0);
                    }
                }
            }
            base
        }
    };
    for it in layers {
        let op = it.opacity * it.fade(t);
        if op <= 0.0 {
            continue;
        }
        if let ItemKind::Text { text, style, .. } = &it.kind {
            let px = style.size * hf * it.tf.scale.max(0.01);
            let img = src.text(text, style, px);
            if let Some(mut g) = geometry(p, it, wf, hf, Some((img.w as f32, img.h as f32))) {
                if g.rot.rem_euclid(360.0).abs() < 0.01 {
                    // alinhado aos pixels: o texto sai nítido (sem reamostrar)
                    g.cx = (g.cx - g.hw).round() + g.hw;
                    g.cy = (g.cy - g.hh).round() + g.hh;
                }
                draw(&mut out, &img, &g, op);
            }
            continue;
        }
        let Some(g) = geometry(p, it, wf, hf, None) else { continue };
        if let Some(img) = layer_image(p, it, t, &g, src) {
            draw(&mut out, &img, &g, op);
        }
    }
    if src.tick % 30 == 0 {
        src.gc();
    }
    out
}

/// Imagem de origem de um item no tamanho em que vai aparecer.
fn layer_image(p: &Project, it: &Item, t: i64, g: &Geo, src: &mut Sources) -> Option<Arc<Frame>> {
    let asset = p.asset(it.asset()?)?;
    // tamanho do arquivo inteiro (sem recorte) na tela
    let fw = (2.0 * g.hw / (g.u1 - g.u0)).ceil().max(2.0) as u32;
    let fh = (2.0 * g.hh / (g.v1 - g.v0)).ceil().max(2.0) as u32;
    match asset.kind {
        AssetKind::Image => src.image(asset, fw, fh),
        // +0,5 ms: tempos arredondados em µs caem logo antes do quadro certo
        AssetKind::Video => src.video(it, asset, it.source_time(t) + 500, fw, fh).map(Arc::new),
        AssetKind::Audio => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vedit::project::{Transform, Item};

    #[test]
    fn draw_rotated_and_flipped() {
        let mut dst = Frame::filled(40, 20, [0, 0, 0, 255]);
        // imagem 2×1: esquerda vermelha, direita azul
        let img = Frame { w: 2, h: 1, px: vec![255, 0, 0, 255, 0, 0, 255, 255] };
        let g = Geo { cx: 20.0, cy: 10.0, hw: 10.0, hh: 5.0, rot: 0.0, u0: 0.0, v0: 0.0, u1: 1.0, v1: 1.0, flip_h: false, flip_v: false };
        draw(&mut dst, &img, &g, 1.0);
        let at = |f: &Frame, x: usize, y: usize| f.px[(y * f.w as usize + x) * 4..][..3].to_vec();
        assert_eq!(at(&dst, 11, 10), vec![255, 0, 0]);
        assert_eq!(at(&dst, 28, 10), vec![0, 0, 255]);
        assert_eq!(at(&dst, 5, 10), vec![0, 0, 0]);
        // espelhado
        let mut d2 = Frame::filled(40, 20, [0, 0, 0, 255]);
        draw(&mut d2, &img, &Geo { flip_h: true, ..g }, 1.0);
        assert_eq!(at(&d2, 11, 10), vec![0, 0, 255]);
        // 180°: igual ao espelho horizontal + vertical (imagem de uma linha)
        let mut d3 = Frame::filled(40, 20, [0, 0, 0, 255]);
        draw(&mut d3, &img, &Geo { rot: 180.0, ..g }, 1.0);
        assert_eq!(at(&d3, 11, 10), vec![0, 0, 255]);
        // 90°: fica em pé (altura 20 na tela, largura 10)
        let mut d4 = Frame::filled(40, 40, [0, 0, 0, 255]);
        draw(&mut d4, &img, &Geo { cy: 20.0, rot: 90.0, ..g }, 1.0);
        assert_eq!(at(&d4, 20, 12), vec![255, 0, 0]); // horário: a esquerda vai para cima
        assert_eq!(at(&d4, 20, 28), vec![0, 0, 255]);
        assert_eq!(at(&d4, 12, 20), vec![0, 0, 0]);
        // meia opacidade
        let mut d5 = Frame::filled(40, 20, [0, 0, 0, 255]);
        draw(&mut d5, &img, &g, 0.5);
        assert!((at(&d5, 11, 10)[0] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn fit_fill_and_crop_geometry() {
        let mut p = Project::new("t");
        p.assets.push(Asset {
            id: 1,
            path: "x".into(),
            rel: None,
            kind: AssetKind::Image,
            duration: 0,
            width: 400,
            height: 400,
            fps: 0.0,
            has_audio: false,
            has_video: true,
            missing: false,
        });
        let mut it = Item::new(2, 0, ItemKind::Image { asset: 1, duration: 1_000_000 });
        let g = geometry(&p, &it, 1920.0, 1080.0, None).unwrap();
        assert_eq!((g.hw, g.hh), (540.0, 540.0)); // quadrado cabe pela altura
        it.tf = Transform { fit: Fit::Fill, ..Default::default() };
        let g = geometry(&p, &it, 1920.0, 1080.0, None).unwrap();
        assert!((g.hw - 960.0).abs() < 0.01 && (g.hh - 960.0).abs() < 0.01);
        it.tf = Transform { crop: [0.25, 0.0, 0.25, 0.0], x: 0.25, ..Default::default() };
        let g = geometry(&p, &it, 1920.0, 1080.0, None).unwrap();
        // metade da largura (200×400) cabe pela altura: 270×540 de meio tamanho
        assert_eq!((g.hw, g.hh), (270.0, 540.0));
        assert_eq!(g.cx, 960.0 + 480.0);
        assert!(g.contains(1440.0, 540.0));
        assert!(!g.contains(1000.0, 540.0));
    }

    #[test]
    fn compose_text_over_color() {
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([10, 20, 30, 255]);
        let st = super::super::project::TextStyle { color: [255, 255, 255, 255], ..Default::default() };
        p.place(Item::new(5, 0, ItemKind::Text { text: "Teste".into(), style: st, duration: 1_000_000 }), 0);
        let mut s = Sources::new(false);
        let f = compose(&p, 500_000, 320, 180, &mut s);
        assert_eq!(f.px[0..3], [10, 20, 30]);
        let changed = f.px.chunks(4).filter(|c| c[..3] != [10, 20, 30]).count();
        assert!(changed > 50);
        let white = f.px.chunks(4).filter(|c| c[0] > 240 && c[1] > 240).count();
        assert!(white > 20, "{white}");
        // fora do item: só o fundo
        let g = compose(&p, 2_000_000, 320, 180, &mut s);
        assert!(g.px.chunks(4).all(|c| c[..3] == [10, 20, 30]));
    }
}
