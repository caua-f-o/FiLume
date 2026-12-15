//! Compositor do editor: monta o quadro da timeline num instante. O mesmo
//! código serve a prévia (tamanho da janela) e a exportação (tamanho final),
//! então os dois mostram exatamente a mesma imagem.

use super::media::{Frame, Reader};
use super::fx::{self, Extra, Lut3};
use super::project::{AnimKind, Asset, AssetKind, Background, Blend, EffectKind, Fit, Item, ItemKind, Project, Shape, ShapeKind, Track, TransKind};
use super::mask::Prepared;
use super::text;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Leitores e imagens em uso (um leitor por item, para trechos do mesmo
/// arquivo não ficarem buscando um no lugar do outro).
pub struct Sources {
    /// Estado do compositor na placa de vídeo (texturas guardadas).
    pub(crate) gpu: Option<super::gpu::State>,
    /// Pode usar a placa de vídeo (falso = sempre a CPU).
    pub allow_gpu: bool,
    readers: HashMap<u64, (Reader, u64, bool)>,
    failed: HashMap<u64, String>,
    images: HashMap<u64, Arc<Frame>>,
    scaled: HashMap<(u64, u32, u32), Arc<Frame>>,
    texts: HashMap<String, (Arc<Frame>, u64)>,
    luts: HashMap<PathBuf, Option<Arc<Lut3>>>,
    tick: u64,
    /// Escala bicúbica (exportação).
    pub hq: bool,
    /// Profundidade de compostos sendo desenhados (contra laços).
    depth: u32,
}

impl Sources {
    pub fn new(hq: bool) -> Sources {
        Sources {
            gpu: None,
            allow_gpu: true,
            readers: HashMap::new(),
            failed: HashMap::new(),
            images: HashMap::new(),
            scaled: HashMap::new(),
            texts: HashMap::new(),
            luts: HashMap::new(),
            tick: 0,
            hq,
            depth: 0,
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
        // prévia: o proxy leve, se já estiver pronto (a exportação lê o original)
        let proxy = if self.hq { None } else { super::proxy::ready(&asset.path) };
        if self.readers.get(&item.id).is_some_and(|(_, _, p)| *p != proxy.is_some()) {
            self.readers.remove(&item.id);
        }
        if !self.readers.contains_key(&item.id) {
            let opened = match &proxy {
                Some(pp) => Reader::open(pp).or_else(|_| Reader::open(&asset.path)),
                None => Reader::open(&asset.path),
            };
            match opened {
                Ok(r) => {
                    self.readers.insert(item.id, (r, tick, proxy.is_some()));
                }
                Err(e) => {
                    self.failed.insert(asset.id, e);
                    return None;
                }
            }
        }
        let (r, last, _) = self.readers.get_mut(&item.id)?;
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

    fn text(&mut self, s: &str, style: &super::project::TextStyle, px: f32, visible: usize, mark: Option<(usize, usize)>) -> Arc<Frame> {
        let vis = visible.min(text::letters(s));
        let k = format!("{}\u{2}{vis}\u{2}{mark:?}", text::key(s, style, px));
        let tick = self.tick;
        if let Some((f, last)) = self.texts.get_mut(&k) {
            *last = tick;
            return f.clone();
        }
        let f = Arc::new(text::render_marked(s, style, px, vis, mark));
        self.texts.insert(k, (f.clone(), tick));
        f
    }

    fn shape(&mut self, sh: &Shape, w: f32, h: f32, border: f32) -> Arc<Frame> {
        let k = format!("\u{3}{:?}{}x{}b{}", sh, w.round(), h.round(), (border * 4.0).round());
        let tick = self.tick;
        if let Some((f, last)) = self.texts.get_mut(&k) {
            *last = tick;
            return f.clone();
        }
        let f = Arc::new(shape_image(sh, w, h, border));
        self.texts.insert(k, (f.clone(), tick));
        f
    }

    /// LUT carregada (uma vez por arquivo).
    fn lut(&mut self, path: &std::path::Path) -> Option<Arc<Lut3>> {
        if let Some(l) = self.luts.get(path) {
            return l.clone();
        }
        let l = match Lut3::load(path) {
            Ok(l) => Some(Arc::new(l)),
            Err(e) => {
                self.failed.insert(u64::MAX, format!("{}: {e}", path.display()));
                None
            }
        };
        self.luts.insert(path.to_path_buf(), l.clone());
        l
    }

    /// Libera o que não foi usado nos últimos quadros.
    fn gc(&mut self) {
        let t = self.tick;
        self.readers.retain(|_, (_, last, _)| t - *last < 90);
        self.texts.retain(|_, (_, last)| t - *last < 300);
        if self.scaled.len() > 32 {
            self.scaled.clear();
        }
    }

    /// Esquece um arquivo (reapontado ou removido).
    pub fn forget(&mut self, asset: u64) {
        self.failed.remove(&asset);
        self.luts.clear();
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
    /// Ponto da camada (centro em 0, 0; antes de girar) → saída.
    pub fn to_out(&self, lx: f32, ly: f32) -> (f32, f32) {
        let (s, c) = self.rot.to_radians().sin_cos();
        (self.cx + lx * c - ly * s, self.cy + lx * s + ly * c)
    }
    /// Ponto da saída → camada (inverso de `to_out`).
    pub fn to_local(&self, x: f32, y: f32) -> (f32, f32) {
        let (s, c) = self.rot.to_radians().sin_cos();
        let (dx, dy) = (x - self.cx, y - self.cy);
        (dx * c + dy * s, -dx * s + dy * c)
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
        // composto: tem o tamanho da tela do projeto
        ItemKind::Compound { .. } => Some((p.canvas.width.max(2) as f32, p.canvas.height.max(2) as f32)),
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
    if it.is_adjust() {
        return Some(full_geo(w, h));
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

/// A tela inteira (camada de ajuste, fundo desfocado).
pub fn full_geo(w: f32, h: f32) -> Geo {
    Geo { cx: w / 2.0, cy: h / 2.0, hw: w / 2.0, hh: h / 2.0, rot: 0.0, u0: 0.0, v0: 0.0, u1: 1.0, v1: 1.0, flip_h: false, flip_v: false }
}

/// Tamanho em pixels de uma forma numa tela de `w` × `h`.
pub fn shape_size(sh: &Shape, w: f32, h: f32, scale: f32) -> (f32, f32, f32) {
    let k = scale.max(0.01);
    ((sh.w * w * k).max(2.0), (sh.h * h * k).max(2.0), (sh.border * w.min(h) * k).max(1.0))
}

/// Desenha a forma (com borda suave) numa imagem `w` × `h`.
pub fn shape_image(sh: &Shape, w: f32, h: f32, border: f32) -> Frame {
    let (wi, hi) = (w.ceil().clamp(2.0, 8192.0) as u32, h.ceil().clamp(2.0, 8192.0) as u32);
    let mut f = Frame::new(wi, hi);
    let (hw, hh) = (w / 2.0, h / 2.0);
    let rad = match sh.kind {
        ShapeKind::Rounded | ShapeKind::RoundedFrame => 0.18 * w.min(h),
        _ => 0.0,
    };
    // distância com sinal até a borda (negativa dentro)
    let sdf = |x: f32, y: f32| -> f32 {
        match sh.kind {
            ShapeKind::Ellipse | ShapeKind::Ring => {
                // aproximação de elipse: escala para círculo
                let (nx, ny) = (x / hw, y / hh);
                ((nx * nx + ny * ny).sqrt() - 1.0) * hw.min(hh)
            }
            _ => {
                let qx = x.abs() - (hw - rad);
                let qy = y.abs() - (hh - rad);
                let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                out + qx.max(qy).min(0.0) - rad
            }
        }
    };
    let ring = sh.kind.outlined();
    let [r, g, b, a] = sh.color;
    for y in 0..hi {
        for x in 0..wi {
            let (px, py) = (x as f32 + 0.5 - hw, y as f32 + 0.5 - hh);
            let d = sdf(px, py);
            let mut cov = (0.5 - d).clamp(0.0, 1.0);
            if ring {
                cov *= (d + border + 0.5).clamp(0.0, 1.0);
            }
            if cov > 0.0 {
                let i = ((y * wi + x) * 4) as usize;
                f.px[i..i + 4].copy_from_slice(&[r, g, b, (cov * a as f32).round() as u8]);
            }
        }
    }
    f
}

/// Geometria de uma forma.
pub fn shape_geometry(p: &Project, it: &Item, w: f32, h: f32) -> Option<Geo> {
    let ItemKind::Shape { shape, .. } = &it.kind else { return None };
    let (sw, sh, _) = shape_size(shape, w, h, it.tf.scale);
    geometry(p, it, w, h, Some((sw, sh)))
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
    draw_ex(dst, img, g, opacity, Blend::Normal, None)
}

#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

#[inline]
fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut o = c;
    if n < 0.0 && l - n > 1e-6 {
        o = o.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 1e-6 {
        o = o.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    o
}

#[inline]
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

#[inline]
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

#[inline]
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let (n, x) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if x - n <= 1e-6 {
        return [0.0; 3];
    }
    c.map(|v| (v - n) * s / (x - n))
}

/// Um canal (0..1) dos modos separáveis (fórmulas do W3C Compositing).
#[inline]
fn blend_ch(mode: Blend, d: f32, s: f32) -> f32 {
    match mode {
        Blend::Darken => d.min(s),
        Blend::Multiply => d * s,
        Blend::ColorBurn => {
            if d >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - d) / s).min(1.0)
            }
        }
        Blend::Lighten => d.max(s),
        Blend::Screen => d + s - d * s,
        Blend::ColorDodge => {
            if d <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (d / (1.0 - s)).min(1.0)
            }
        }
        Blend::Add => (d + s).min(1.0),
        Blend::Overlay => blend_ch(Blend::HardLight, s, d),
        Blend::HardLight => {
            if s <= 0.5 {
                d * 2.0 * s
            } else {
                let s2 = 2.0 * s - 1.0;
                d + s2 - d * s2
            }
        }
        Blend::SoftLight => {
            if s <= 0.5 {
                d - (1.0 - 2.0 * s) * d * (1.0 - d)
            } else {
                let dd = if d <= 0.25 { ((16.0 * d - 12.0) * d + 4.0) * d } else { d.sqrt() };
                d + (2.0 * s - 1.0) * (dd - d)
            }
        }
        Blend::Difference => (d - s).abs(),
        Blend::Exclusion => d + s - 2.0 * d * s,
        _ => s,
    }
}

/// Cor mesclada (0..1) de `s` (camada) sobre `d` (o que está embaixo).
#[inline]
pub fn blend3(mode: Blend, d: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    match mode {
        Blend::Normal => s,
        Blend::Hue => set_lum(set_sat(s, sat(d)), lum(d)),
        Blend::Saturation => set_lum(set_sat(d, sat(s)), lum(d)),
        Blend::Color => set_lum(s, lum(d)),
        Blend::Luminosity => set_lum(d, lum(s)),
        _ => [blend_ch(mode, d[0], s[0]), blend_ch(mode, d[1], s[1]), blend_ch(mode, d[2], s[2])],
    }
}

/// Como `draw`, com modo de mesclagem e recorte (x0, y0, x1, y1) na saída.
pub fn draw_ex(dst: &mut Frame, img: &Frame, g: &Geo, opacity: f32, mode: Blend, clip: Option<[f32; 4]>) {
    draw_masked(dst, img, g, opacity, mode, clip, None)
}

/// Como `draw_ex`, com máscara (no espaço da camada).
pub fn draw_masked(dst: &mut Frame, img: &Frame, g: &Geo, opacity: f32, mode: Blend, clip: Option<[f32; 4]>, mask: Option<&Prepared>) {
    if img.w == 0 || img.h == 0 || opacity <= 0.0 || g.hw <= 0.0 || g.hh <= 0.0 {
        return;
    }
    let corners = g.corners();
    let minx = corners.iter().map(|c| c.0).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxx = corners.iter().map(|c| c.0).fold(f32::MIN, f32::max).ceil().min(dst.w as f32) as i64;
    let miny = corners.iter().map(|c| c.1).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
    let maxy = corners.iter().map(|c| c.1).fold(f32::MIN, f32::max).ceil().min(dst.h as f32) as i64;
    let (minx, maxx, miny, maxy) = match clip {
        Some([x0, y0, x1, y1]) => (
            minx.max(x0.round() as i64),
            maxx.min(x1.round() as i64),
            miny.max(y0.round() as i64),
            maxy.min(y1.round() as i64),
        ),
        None => (minx, maxx, miny, maxy),
    };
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
                let cov = match mask {
                    Some(m) => cov * m.coverage(lx, ly),
                    None => cov,
                };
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
                if o[3] < 255 {
                    // destino transparente (conteúdo de composto): "por cima" com alfa
                    let da = o[3] as f32 / 255.0;
                    let d = [o[0] as f32 / 255.0, o[1] as f32 / 255.0, o[2] as f32 / 255.0];
                    let s3 = [sp[0] / 255.0, sp[1] / 255.0, sp[2] / 255.0];
                    let b = if mode == Blend::Normal { s3 } else { blend3(mode, d, s3) };
                    let oa = a + da * (1.0 - a);
                    for k in 0..3 {
                        let cs = (1.0 - da) * s3[k] + da * b[k];
                        let v = if oa > 0.0 { (cs * a + d[k] * da * (1.0 - a)) / oa } else { 0.0 };
                        o[k] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                    o[3] = (oa * 255.0).round().clamp(0.0, 255.0) as u8;
                    continue;
                }
                if mode == Blend::Normal {
                    for k in 0..3 {
                        let d = o[k] as f32;
                        o[k] = (d * (1.0 - a) + sp[k] * a).round().clamp(0.0, 255.0) as u8;
                    }
                } else {
                    let d = [o[0] as f32 / 255.0, o[1] as f32 / 255.0, o[2] as f32 / 255.0];
                    let c = blend3(mode, d, [sp[0] / 255.0, sp[1] / 255.0, sp[2] / 255.0]);
                    for k in 0..3 {
                        o[k] = ((d[k] * (1.0 - a) + c[k] * a) * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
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

/// Papel de um item numa transição: (tipo, progresso 0..1).
#[derive(Clone, Copy, Debug, Default)]
pub struct Roles {
    /// Este item está saindo (o próximo entra com transição).
    pub out: Option<(TransKind, f32)>,
    /// Este item está entrando (transição a partir do anterior).
    pub enter: Option<(TransKind, f32)>,
}

/// Itens visuais ativos em `t`, de baixo para cima, com o papel nas transições
/// (durante a transição o item anterior continua e o seguinte começa antes).
pub fn layers_at(p: &Project, t: i64) -> Vec<(&Item, Roles)> {
    layers_in(&p.tracks, t)
}

/// Como `layers_at`, para trilhas quaisquer (as de um composto).
pub fn layers_in(tracks: &[Track], t: i64) -> Vec<(&Item, Roles)> {
    let mut v = Vec::new();
    for tr in tracks.iter().rev() {
        if tr.hidden {
            continue;
        }
        for (i, it) in tr.items.iter().enumerate() {
            if !it.is_visual() {
                continue;
            }
            let mut roles = Roles::default();
            let mut a = it.start;
            let mut b = it.end();
            // transição de entrada (com o anterior colado)
            if let (Some(trn), Some(prev)) = (it.transition, i.checked_sub(1).and_then(|j| tr.items.get(j))) {
                if (it.start - prev.end()).abs() <= super::project::ADJACENT && prev.is_visual() {
                    let d = trn.duration.min(it.duration()).min(prev.duration()).max(super::project::MIN_LEN);
                    let w0 = it.start - d / 2;
                    a = w0;
                    if t >= w0 && t < w0 + d {
                        roles.enter = Some((trn.kind, ((t - w0) as f32 / d as f32).clamp(0.0, 1.0)));
                    }
                }
            }
            // transição de saída (o próximo colado tem transição)
            if let Some(next) = tr.items.get(i + 1) {
                if let Some(trn) = next.transition {
                    if (next.start - it.end()).abs() <= super::project::ADJACENT && next.is_visual() {
                        let d = trn.duration.min(it.duration()).min(next.duration()).max(super::project::MIN_LEN);
                        let w0 = next.start - d / 2;
                        b = w0 + d;
                        if t >= w0 && t < w0 + d {
                            roles.out = Some((trn.kind, ((t - w0) as f32 / d as f32).clamp(0.0, 1.0)));
                        }
                    }
                }
            }
            if a <= t && t < b {
                v.push((it, roles));
            }
        }
    }
    v
}

/// Itens visuais ativos em `t`, de baixo para cima.
pub fn visible_at(p: &Project, t: i64) -> Vec<&Item> {
    layers_at(p, t).into_iter().map(|(i, _)| i).collect()
}

/// Modificações de uma camada num instante (animações e transições).
#[derive(Clone, Copy, Debug)]
pub struct Mods {
    pub op: f32,
    /// Deslocamento (pixels da saída).
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
    pub clip: Option<[f32; 4]>,
    pub dark: f32,
    pub light: f32,
    /// Desfoque, em pixels da saída.
    pub blur: f32,
    /// Letras visíveis (máquina de escrever).
    pub letters: usize,
    pub skip: bool,
}

impl Default for Mods {
    fn default() -> Self {
        Mods { op: 1.0, dx: 0.0, dy: 0.0, scale: 1.0, clip: None, dark: 0.0, light: 0.0, blur: 0.0, letters: usize::MAX, skip: false }
    }
}

fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - x.clamp(0.0, 1.0)).powi(3)
}

fn ease_back(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.70158 * x * x * x + 1.70158 * x * x
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Animação de entrada (`k` de 0 a 1) ou de saída (`k` de 1 a 0, `out`).
fn anim(m: &mut Mods, kind: AnimKind, k: f32, out: bool, it: &Item, w: f32, h: f32) {
    let e = ease_out(k);
    let dir = if out { -1.0 } else { 1.0 };
    match kind {
        AnimKind::Fade => m.op *= k,
        AnimKind::Rise => {
            m.op *= e;
            m.dy += (1.0 - e) * 0.08 * h * dir;
        }
        AnimKind::SlideLeft => {
            m.op *= e.min(1.0);
            m.dx += (1.0 - e) * 0.25 * w * dir;
        }
        AnimKind::SlideRight => {
            m.op *= e.min(1.0);
            m.dx -= (1.0 - e) * 0.25 * w * dir;
        }
        AnimKind::Zoom => {
            m.op *= e;
            m.scale *= 0.4 + 0.6 * e;
        }
        AnimKind::Pop => {
            m.op *= (k * 3.0).min(1.0);
            m.scale *= ease_back(k).max(0.01);
        }
        AnimKind::Typewriter => match &it.kind {
            ItemKind::Text { text, .. } => {
                let n = text::letters(text);
                m.letters = m.letters.min((n as f32 * k).round() as usize);
            }
            _ => m.op *= k,
        },
    }
}

/// Modificações do item `it` em `t` (animações e transições).
pub fn mods_at(it: &Item, roles: Roles, t: i64, w: f32, h: f32) -> Mods {
    let mut m = Mods::default();
    let (start, end) = (it.start, it.end());
    if let Some(a) = it.anim_in {
        if a.duration > 0 && t < start + a.duration {
            anim(&mut m, a.kind, (t - start) as f32 / a.duration as f32, false, it, w, h);
        }
    }
    if let Some(a) = it.anim_out {
        if a.duration > 0 && t > end - a.duration {
            anim(&mut m, a.kind, (end - t) as f32 / a.duration as f32, true, it, w, h);
        }
    }
    if let Some((kind, p)) = roles.out {
        match kind {
            TransKind::Dissolve | TransKind::WipeLeft | TransKind::WipeRight => {}
            TransKind::Black | TransKind::White => {
                if p >= 0.5 {
                    m.skip = true;
                }
                let k = (2.0 * p).min(1.0);
                if kind == TransKind::Black {
                    m.dark = m.dark.max(k);
                } else {
                    m.light = m.light.max(k);
                }
            }
            TransKind::SlideLeft => m.dx -= ease_inout(p) * w,
            TransKind::SlideUp => m.dy -= ease_inout(p) * h,
            TransKind::Zoom => m.scale *= 1.0 + 0.6 * p * p,
            TransKind::Blur => m.blur = m.blur.max((std::f32::consts::PI * p).sin() * 0.04 * w.min(h)),
        }
    }
    if let Some((kind, p)) = roles.enter {
        match kind {
            TransKind::Dissolve => m.op *= p,
            TransKind::Black | TransKind::White => {
                if p < 0.5 {
                    m.skip = true;
                }
                let k = (2.0 * (1.0 - p)).min(1.0);
                if kind == TransKind::Black {
                    m.dark = m.dark.max(k);
                } else {
                    m.light = m.light.max(k);
                }
            }
            TransKind::WipeLeft => {
                let x0 = (1.0 - ease_inout(p)) * w;
                m.clip = Some([x0, 0.0, w, h]);
            }
            TransKind::WipeRight => m.clip = Some([0.0, 0.0, ease_inout(p) * w, h]),
            TransKind::SlideLeft => m.dx += (1.0 - ease_inout(p)) * w,
            TransKind::SlideUp => m.dy += (1.0 - ease_inout(p)) * h,
            TransKind::Zoom => {
                m.scale *= 1.4 - 0.4 * ease_out(p);
                m.op *= smooth(0.2, 0.7, p);
            }
            TransKind::Blur => {
                m.blur = m.blur.max((std::f32::consts::PI * p).sin() * 0.04 * w.min(h));
                m.op *= smooth(0.35, 0.65, p);
            }
        }
    }
    m
}

fn ease_inout(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

/// Movimentos contínuos (Ken Burns e rolagem de créditos) aplicados à geometria.
pub fn motion(it: &Item, t: i64, g: &mut Geo, w: f32, h: f32) {
    let dur = it.duration().max(1) as f32;
    let q = ((t - it.start) as f32 / dur).clamp(0.0, 1.0);
    for e in &it.effects {
        let a = e.amount.clamp(0.0, 1.0);
        match e.kind {
            EffectKind::ZoomIn => {
                let s = 1.0 + 0.3 * a * q;
                g.hw *= s;
                g.hh *= s;
                g.cx -= 0.03 * w * a * q;
            }
            EffectKind::ZoomOut => {
                let s = 1.0 + 0.3 * a * (1.0 - q);
                g.hw *= s;
                g.hh *= s;
                g.cx += 0.03 * w * a * (1.0 - q);
            }
            EffectKind::Roll => {
                // entra por baixo e sai por cima ao longo do item
                let top = h + g.hh;
                let bottom = -g.hh;
                g.cy = top + (bottom - top) * q;
            }
            _ => {}
        }
    }
}

/// Geometria final (com animações e movimentos) de um item de texto/forma,
/// dado o tamanho da imagem gerada.
fn finish_geo(mut g: Geo, it: &Item, t: i64, m: &Mods, w: f32, h: f32) -> Geo {
    motion(it, t, &mut g, w, h);
    g.cx += m.dx;
    g.cy += m.dy;
    g.hw *= m.scale;
    g.hh *= m.scale;
    g
}

/// Geometria de um item como aparece em `t` (para a prévia e os testes).
pub fn geometry_at(p: &Project, it: &Item, t: i64, w: f32, h: f32) -> Option<Geo> {
    let itc = it.at(t);
    let it: &Item = &itc;
    let g = match &it.kind {
        ItemKind::Text { .. } => text_geometry(p, it, w, h)?,
        ItemKind::Shape { .. } => shape_geometry(p, it, w, h)?,
        _ => geometry(p, it, w, h, None)?,
    };
    let m = mods_at(it, Roles::default(), t, w, h);
    Some(finish_geo(g, it, t, &m, w, h))
}

/// Fundo do quadro.
pub(crate) enum Bg {
    Color([u8; 3]),
    Image(Frame),
    /// Transparente (conteúdo de composto).
    Clear,
}

/// Uma camada pronta para desenhar (tudo o que depende do projeto já resolvido).
pub(crate) struct LayerOp {
    /// O item com os valores do instante (keyframes aplicados).
    pub it: Item,
    /// Imagem da camada (`None` na camada de ajuste, que usa o quadro até aqui).
    pub img: Option<Arc<Frame>>,
    pub g: Geo,
    pub op: f32,
    pub ex: Extra,
    /// Passa pelos efeitos de pixel.
    pub fx: bool,
    /// Pixels da imagem por pixel da tela.
    pub k: f32,
    pub lut: Option<Arc<Lut3>>,
    pub mask: Option<Prepared>,
    pub clip: Option<[f32; 4]>,
    /// Tempo dentro do item (µs).
    pub tl: i64,
}

/// O quadro decidido, antes de desenhar.
pub(crate) struct Plan {
    pub w: u32,
    pub h: u32,
    pub bg: Bg,
    pub layers: Vec<LayerOp>,
}

/// Quadro da timeline no instante `t`, no tamanho `w` × `h`. Usa a placa de
/// vídeo quando dá (ver `gpu`); senão, ou se ela falhar, a CPU.
pub fn compose(p: &Project, t: i64, w: u32, h: u32, src: &mut Sources) -> Frame {
    src.tick += 1;
    let plan = plan(p, t, w, h, src);
    let out = match super::gpu::try_render(&plan, src) {
        Some(f) => f,
        None => run_cpu(plan),
    };
    if src.tick % 30 == 0 {
        src.gc();
    }
    out
}

/// Sempre na CPU (referência dos testes de ouro da placa de vídeo).
pub fn compose_cpu(p: &Project, t: i64, w: u32, h: u32, src: &mut Sources) -> Frame {
    src.tick += 1;
    let out = run_cpu(plan(p, t, w, h, src));
    if src.tick % 30 == 0 {
        src.gc();
    }
    out
}

pub(crate) fn plan(p: &Project, t: i64, w: u32, h: u32, src: &mut Sources) -> Plan {
    plan_tracks(p, &p.tracks, t, w, h, src, false)
}

/// Plano de um conjunto de trilhas (`clear`: fundo transparente, para compostos).
pub(crate) fn plan_tracks(p: &Project, tracks: &[Track], t: i64, w: u32, h: u32, src: &mut Sources, clear: bool) -> Plan {
    let (wf, hf) = (w as f32, h as f32);
    let layers = layers_in(tracks, t);
    let bg = match p.canvas.background {
        _ if clear => Bg::Clear,
        Background::Color(c) => Bg::Color([c[0], c[1], c[2]]),
        Background::Blur => {
            let mut base = Frame::filled(w, h, [0, 0, 0, 255]);
            // o vídeo/foto de baixo, ampliado e desfocado
            if let Some((it, _)) = layers.iter().find(|(i, _)| i.is_base()) {
                let itc = it.at(t);
                let it: &Item = &itc;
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
                        draw(&mut base, &small, &full_geo(wf, hf), 1.0);
                    }
                }
            }
            Bg::Image(base)
        }
    };
    let mut ops = Vec::new();
    for (it0, roles) in layers {
        // keyframes: o item com os valores deste instante
        let it: Item = it0.at(t).into_owned();
        let m = mods_at(&it, roles, t, wf, hf);
        if m.skip {
            continue;
        }
        // entradas/saídas graduais contam só dentro do item (a transição estende)
        let tc = t.clamp(it.start, (it.end() - 1).max(it.start));
        let op = it.opacity * it.fade(tc) * m.op;
        if op <= 0.003 {
            continue;
        }
        let ex = Extra { dark: m.dark, light: m.light, blur: m.blur };
        let tl = t - it.start;
        if it.is_adjust() {
            // camada de ajuste: o quadro até aqui, ajustado, volta por cima
            if !fx::active(&it) && ex.dark <= 0.0 && ex.light <= 0.0 && ex.blur <= 0.3 && it.blend == Blend::Normal {
                continue;
            }
            let lut = it.lut.as_ref().and_then(|l| src.lut(&l.path));
            let mask = it.mask.as_ref().map(|mk| mk.prepare(wf, hf));
            ops.push(LayerOp { img: None, g: full_geo(wf, hf), op, ex, fx: true, k: 1.0, lut, mask, clip: m.clip, tl, it });
            continue;
        }
        let (img, g, generated) = match &it.kind {
            ItemKind::Text { text, style, .. } => {
                let px = style.size * hf * it.tf.scale.max(0.01);
                let mark = if style.highlight.is_some() { super::captions::marked_letters(text, &it.words, tl) } else { None };
                let img = src.text(text, style, px, m.letters, mark);
                let Some(g) = geometry(p, &it, wf, hf, Some((img.w as f32, img.h as f32))) else { continue };
                (img, finish_geo(g, &it, t, &m, wf, hf), true)
            }
            ItemKind::Adjust { .. } => continue,
            ItemKind::Shape { shape, .. } => {
                let (sw, sh, border) = shape_size(shape, wf, hf, it.tf.scale);
                let img = src.shape(shape, sw, sh, border);
                let Some(g) = geometry(p, &it, wf, hf, Some((sw, sh))) else { continue };
                (img, finish_geo(g, &it, t, &m, wf, hf), true)
            }
            _ => {
                let Some(g) = geometry(p, &it, wf, hf, None) else { continue };
                let g = finish_geo(g, &it, t, &m, wf, hf);
                let Some(img) = layer_image(p, &it, t, &g, src) else { continue };
                (img, g, false)
            }
        };
        let mut g = g;
        let use_fx = fx::active(&it) || ex.dark > 0.0 || ex.light > 0.0 || ex.blur > 0.3;
        let lut = if use_fx { it.lut.as_ref().and_then(|l| src.lut(&l.path)) } else { None };
        // pixels da imagem por pixel da tela
        let shown_w = 2.0 * g.hw / (g.u1 - g.u0).max(0.01);
        let k = img.w as f32 / shown_w.max(1.0);
        if generated && g.rot.rem_euclid(360.0).abs() < 0.01 && (m.scale - 1.0).abs() < 1e-4 {
            // alinhado aos pixels: o texto sai nítido (sem reamostrar)
            g.cx = (g.cx - g.hw).round() + g.hw;
            g.cy = (g.cy - g.hh).round() + g.hh;
        }
        let mask = it.mask.as_ref().map(|mk| mk.prepare(2.0 * g.hw, 2.0 * g.hh));
        ops.push(LayerOp { img: Some(img), g, op, ex, fx: use_fx, k, lut, mask, clip: m.clip, tl, it });
    }
    Plan { w, h, bg, layers: ops }
}

/// Desenha o plano na CPU.
pub(crate) fn run_cpu(plan: Plan) -> Frame {
    let (w, h) = (plan.w, plan.h);
    let short = (w as f32).min(h as f32);
    let mut out = match plan.bg {
        Bg::Color(c) => Frame::filled(w, h, [c[0], c[1], c[2], 255]),
        Bg::Image(f) => f,
        Bg::Clear => Frame::new(w, h),
    };
    for l in plan.layers {
        let img = match l.img {
            None => Arc::new(fx::apply(&out, &l.it, l.tl, l.lut.as_deref(), l.ex, 1.0, short)),
            Some(img) if l.fx => Arc::new(fx::apply(&img, &l.it, l.tl, l.lut.as_deref(), l.ex, l.k, short)),
            Some(img) => img,
        };
        draw_masked(&mut out, &img, &l.g, l.op, l.it.blend, l.clip, l.mask.as_ref());
    }
    out
}

/// Imagem de origem de um item no tamanho em que vai aparecer.
fn layer_image(p: &Project, it: &Item, t: i64, g: &Geo, src: &mut Sources) -> Option<Arc<Frame>> {
    // tamanho do arquivo inteiro (sem recorte) na tela
    let fw = (2.0 * g.hw / (g.u1 - g.u0)).ceil().max(2.0) as u32;
    let fh = (2.0 * g.hh / (g.v1 - g.v0)).ceil().max(2.0) as u32;
    if let Some(seq) = it.compound() {
        // composto: o conteúdo da sequência neste instante, com fundo transparente
        if src.depth >= 6 || p.open.contains(&seq) {
            return None;
        }
        let tracks = p.seq_tracks(seq)?;
        // a imagem do composto não passa do dobro da tela (zoom grande)
        let k = ((p.canvas.width.max(2) * 2) as f32 / fw as f32).min(1.0);
        let (fw, fh) = (((fw as f32 * k) as u32).max(2), ((fh as f32 * k) as u32).max(2));
        src.depth += 1;
        let plan = plan_tracks(p, tracks, it.source_time(t), fw, fh, src, true);
        let f = run_cpu(plan);
        src.depth -= 1;
        return Some(Arc::new(f));
    }
    let asset = p.asset(it.asset()?)?;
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

    #[test]
    fn compose_follows_keyframes() {
        use crate::vedit::props::Prop;
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([0, 0, 0, 255]);
        let mut it = full_shape(5, 0, [255, 255, 255, 255]);
        it.toggle_key(Prop::Opacity, 0);
        it.set_value(Prop::Opacity, 0, 0.0);
        it.set_value(Prop::Opacity, 1_000_000, 1.0);
        p.place(it, 0);
        let mut s = Sources::new(false);
        let lum = |t| compose(&p, t, 64, 36, &mut Sources::new(false)).px[(18 * 64 + 32) * 4];
        let _ = &mut s;
        assert!(lum(0) < 5);
        let mid = lum(500_000);
        assert!((110..=145).contains(&mid), "{mid}");
        assert!(lum(1_500_000) > 250);
        // geometria animada (posição)
        let mut q = Project::new("t");
        let mut it = full_shape(6, 0, [255, 0, 0, 255]);
        it.toggle_key(Prop::X, 0);
        it.set_value(Prop::X, 1_000_000, 0.5);
        q.place(it, 0);
        let it = q.tracks[0].items[0].clone();
        let g0 = geometry_at(&q, &it, 0, 100.0, 100.0).unwrap();
        let g1 = geometry_at(&q, &it, 1_000_000, 100.0, 100.0).unwrap();
        assert!(g1.cx > g0.cx + 10.0, "{} {}", g0.cx, g1.cx);
    }

    fn full_shape(id: u64, start: i64, color: [u8; 4]) -> Item {
        let mut sh = Shape::new(ShapeKind::Rectangle);
        sh.color = color;
        sh.w = 1.0;
        sh.h = 1.0;
        Item::new(id, start, ItemKind::Shape { shape: sh, duration: 2_000_000 })
    }

    #[test]
    fn compound_renders_like_its_content() {
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([20, 40, 60, 255]);
        let mut a = full_shape(1, 0, [255, 0, 0, 255]);
        if let ItemKind::Shape { shape, .. } = &mut a.kind {
            shape.w = 0.5;
            shape.h = 0.5;
        }
        a.tf.x = -0.2;
        p.place(a, 0);
        let mut b = full_shape(2, 500_000, [0, 0, 255, 160]);
        if let ItemKind::Shape { shape, .. } = &mut b.kind {
            shape.w = 0.3;
            shape.h = 0.3;
        }
        // (mesclagens dentro do composto só se misturam com o conteúdo dele, como no Premiere)
        p.tracks.insert(0, Track { id: 50, items: vec![b], ..Default::default() });
        p.next_id = 100;
        let mut s = Sources::new(false);
        let before: Vec<Frame> = [100_000, 900_000, 2_200_000].iter().map(|&t| compose(&p, t, 160, 90, &mut s)).collect();
        let c = p.make_compound(&[1, 2], "Composto 1").unwrap();
        assert_eq!(p.tracks.iter().flat_map(|t| t.items.iter()).count(), 1);
        assert_eq!(p.item(c).unwrap().duration(), 2_500_000);
        for (k, &t) in [100_000i64, 900_000, 2_200_000].iter().enumerate() {
            let f = compose(&p, t, 160, 90, &mut s);
            let diff = f.px.iter().zip(&before[k].px).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(diff <= 2, "t={t}: diferença {diff}");
        }
        // composto com opacidade: o fundo aparece por baixo
        p.item_mut(c).unwrap().opacity = 0.5;
        let f = compose(&p, 100_000, 160, 90, &mut s);
        let px = &f.px[((45 * 160 + 48) * 4) as usize..][..3];
        assert!((px[0] as i32 - 137).abs() <= 3 && (px[2] as i32 - 30).abs() <= 3, "{px:?}");
        p.item_mut(c).unwrap().opacity = 1.0;
        // abrir, mexer e fechar: o composto acompanha
        assert!(p.enter(c));
        assert_eq!(p.open.len(), 1);
        assert_eq!(p.tracks.iter().flat_map(|t| t.items.iter()).count(), 2);
        assert_eq!(p.root_tracks().iter().flat_map(|t| t.items.iter()).count(), 1);
        let id2 = p.tracks.iter().flat_map(|t| t.items.iter()).find(|i| i.start == 500_000).unwrap().id;
        p.trim_end(id2, 3_000_000);
        // gravado sempre fechado
        let closed = p.closed();
        assert!(closed.open.is_empty());
        assert_eq!(closed.item(c).unwrap().duration(), 3_000_000);
        assert!(p.leave());
        assert_eq!(p.item(c).unwrap().duration(), 3_000_000);
        // desfazer o composto devolve os itens no mesmo lugar
        let back = p.break_compound(c);
        assert_eq!(back.len(), 2);
        assert!(p.sequences.is_empty());
        let f = compose(&p, 900_000, 160, 90, &mut s);
        let diff = f.px.iter().zip(&before[1].px).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        assert!(diff <= 2);
    }

    #[test]
    fn shapes_blend_and_transitions() {
        use crate::vedit::project::{Transition, TransKind};
        let at = |f: &Frame, x: u32, y: u32| f.px[((y * f.w + x) * 4) as usize..][..3].to_vec();
        // forma no centro
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([0, 0, 0, 255]);
        let mut it = full_shape(1, 0, [255, 0, 0, 255]);
        if let ItemKind::Shape { shape, .. } = &mut it.kind {
            shape.w = 0.5;
            shape.h = 0.5;
        }
        p.place(it, 0);
        let mut s = Sources::new(false);
        let f = compose(&p, 500_000, 160, 90, &mut s);
        assert_eq!(at(&f, 80, 45), vec![255, 0, 0]);
        assert_eq!(at(&f, 5, 5), vec![0, 0, 0]);

        // multiplicar sobre cinza
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([200, 200, 200, 255]);
        let mut it = full_shape(1, 0, [128, 128, 128, 255]);
        it.blend = Blend::Multiply;
        p.place(it, 0);
        let f = compose(&p, 500_000, 32, 18, &mut s);
        assert!((at(&f, 16, 9)[0] as i32 - 100).abs() <= 1);

        // transição: vermelho (0–2 s) → azul (2–4 s), 1 s centrada no corte
        let mut p = Project::new("t");
        p.place(full_shape(1, 0, [255, 0, 0, 255]), 0);
        let mut b = full_shape(2, 2_000_000, [0, 0, 255, 255]);
        b.transition = Some(Transition { kind: TransKind::Dissolve, duration: 1_000_000 });
        p.place(b, 0);
        assert_eq!(p.tracks.len(), 1);
        assert_eq!(at(&compose(&p, 1_400_000, 32, 18, &mut s), 16, 9), vec![255, 0, 0]);
        let mid = at(&compose(&p, 2_000_000, 32, 18, &mut s), 16, 9);
        assert!((mid[0] as i32 - 128).abs() <= 2 && (mid[2] as i32 - 128).abs() <= 2, "{mid:?}");
        assert_eq!(at(&compose(&p, 2_600_000, 32, 18, &mut s), 16, 9), vec![0, 0, 255]);
        // cortina: no meio, esquerda ainda vermelha e direita já azul
        p.item_mut(2).unwrap().transition = Some(Transition { kind: TransKind::WipeLeft, duration: 1_000_000 });
        let f = compose(&p, 2_000_000, 32, 18, &mut s);
        assert_eq!(at(&f, 3, 9), vec![255, 0, 0]);
        assert_eq!(at(&f, 29, 9), vec![0, 0, 255]);
        // pelo preto: no meio fica escuro
        p.item_mut(2).unwrap().transition = Some(Transition { kind: TransKind::Black, duration: 1_000_000 });
        let c = at(&compose(&p, 2_000_000, 32, 18, &mut s), 16, 9);
        assert!(c.iter().all(|v| *v < 10), "{c:?}");
        // empurrar: no meio metade de cada
        p.item_mut(2).unwrap().transition = Some(Transition { kind: TransKind::SlideLeft, duration: 1_000_000 });
        let f = compose(&p, 2_000_000, 32, 18, &mut s);
        assert_eq!(at(&f, 3, 9), vec![255, 0, 0]);
        assert_eq!(at(&f, 29, 9), vec![0, 0, 255]);
        // sem estar colado, não há transição
        p.move_items(&[2], 500_000, 0);
        assert_eq!(at(&compose(&p, 2_100_000, 32, 18, &mut s), 16, 9), vec![0, 0, 0]);
    }

    #[test]
    fn blend_modes_match_reference_values() {
        let (d, s) = ([0.8, 0.5, 0.2], [0.4, 0.6, 0.9]);
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        assert!(near(blend3(Blend::Darken, d, s), [0.4, 0.5, 0.2]));
        assert!(near(blend3(Blend::Lighten, d, s), [0.8, 0.6, 0.9]));
        assert!(near(blend3(Blend::Multiply, d, s), [0.32, 0.3, 0.18]));
        assert!(near(blend3(Blend::Screen, d, s), [0.88, 0.8, 0.92]));
        assert!(near(blend3(Blend::Add, d, s), [1.0, 1.0, 1.0_f32.min(1.1)]));
        assert!(near(blend3(Blend::Difference, d, s), [0.4, 0.1, 0.7]));
        assert!(near(blend3(Blend::Exclusion, d, s), [0.56, 0.5, 0.74]));
        // sobrepor = luz forte com as camadas trocadas
        assert!(near(blend3(Blend::Overlay, d, s), blend3(Blend::HardLight, s, d)));
        assert!(near(blend3(Blend::ColorDodge, [0.5; 3], [0.5; 3]), [1.0; 3]));
        assert!(near(blend3(Blend::ColorBurn, [0.5; 3], [0.5; 3]), [0.0; 3]));
        // luz suave com 0,5 não muda nada
        assert!(near(blend3(Blend::SoftLight, d, [0.5; 3]), d));
        // luminosidade: cinza da camada, cor de baixo → cinza
        let l = blend3(Blend::Luminosity, [1.0, 0.0, 0.0], [0.5; 3]);
        assert!((lum(l) - 0.5).abs() < 1e-3);
        // cor: matiz/saturação da camada, brilho de baixo
        let c = blend3(Blend::Color, [0.5; 3], [1.0, 0.0, 0.0]);
        assert!(c[0] > c[1] && (lum(c) - 0.5).abs() < 1e-3, "{c:?}");
        // saturação de um cinza deixa cinza
        let g = blend3(Blend::Saturation, [0.3, 0.6, 0.9], [0.5; 3]);
        assert!((g[0] - g[2]).abs() < 1e-3);
        let h = blend3(Blend::Hue, [0.5; 3], [1.0, 0.0, 0.0]);
        assert!(near(h, [0.5; 3]), "matiz sobre cinza: sem saturação, fica cinza");
        // todos os 17 ficam em 0..1
        for m in Blend::ALL {
            let o = blend3(m, d, s);
            assert!(o.iter().all(|v| (-1e-4..=1.0001).contains(v)), "{m:?} {o:?}");
        }
    }

    #[test]
    fn mask_on_layer_and_adjustment_layer() {
        use crate::vedit::mask::{Mask, MaskKind};
        let at = |f: &Frame, x: u32, y: u32| f.px[((y * f.w + x) * 4) as usize..][..3].to_vec();
        // forma branca na tela inteira com máscara elíptica no meio
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([0, 0, 0, 255]);
        let mut it = full_shape(1, 0, [255, 255, 255, 255]);
        it.mask = Some(Mask::new(MaskKind::Ellipse));
        p.place(it, 0);
        let mut s = Sources::new(false);
        let f = compose(&p, 500_000, 160, 90, &mut s);
        assert_eq!(at(&f, 80, 45), vec![255, 255, 255]);
        assert_eq!(at(&f, 5, 5), vec![0, 0, 0]);
        // invertida
        p.item_mut(1).unwrap().mask.as_mut().unwrap().invert = true;
        let f = compose(&p, 500_000, 160, 90, &mut s);
        assert_eq!(at(&f, 80, 45), vec![0, 0, 0]);
        assert_eq!(at(&f, 5, 5), vec![255, 255, 255]);
        // máscara animada: anda para a direita
        {
            let it = p.item_mut(1).unwrap();
            it.mask.as_mut().unwrap().invert = false;
            it.toggle_key(crate::vedit::props::Prop::MaskX, 0);
            it.set_value(crate::vedit::props::Prop::MaskX, 1_000_000, 0.3);
        }
        let f = compose(&p, 1_000_000, 160, 90, &mut s);
        assert_eq!(at(&f, 80 + 48, 45), vec![255, 255, 255]);
        assert_eq!(at(&f, 60, 45), vec![0, 0, 0]);

        // camada de ajuste: cinza embaixo, ajuste P&B... aqui exposição para cima
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([0, 0, 0, 255]);
        p.place(full_shape(1, 0, [100, 100, 100, 255]), 0);
        let mut adj = Item::new(2, 0, ItemKind::Adjust { duration: 2_000_000 });
        adj.color.exposure = 0.5;
        p.place(adj, 0);
        assert_eq!(p.tracks.len(), 2);
        let base = 100;
        let f = compose(&p, 500_000, 64, 36, &mut s);
        let lit = at(&f, 32, 18)[0];
        assert!(lit > base + 30, "o ajuste clareia o que está embaixo: {lit}");
        // metade da opacidade: no meio do caminho
        p.item_mut(2).unwrap().opacity = 0.5;
        let half = at(&compose(&p, 500_000, 64, 36, &mut s), 32, 18)[0];
        assert!(half > base + 10 && half < lit - 10, "{half} {lit}");
        // só dentro da máscara (metade de cima)
        {
            let a = p.item_mut(2).unwrap();
            a.opacity = 1.0;
            a.mask = Some(Mask::new(MaskKind::Split));
        }
        let f = compose(&p, 500_000, 64, 36, &mut s);
        assert_eq!(at(&f, 32, 4)[0], lit);
        assert_eq!(at(&f, 32, 32)[0], base as u8);
        // fora do tempo do ajuste, nada muda
        p.item_mut(2).unwrap().kind = ItemKind::Adjust { duration: 100_000 };
        assert_eq!(at(&compose(&p, 500_000, 64, 36, &mut s), 32, 4)[0], base as u8);
        // uma camada acima do ajuste não é afetada
        let mut p = Project::new("t");
        p.canvas.background = Background::Color([0, 0, 0, 255]);
        let mut adj = Item::new(2, 0, ItemKind::Adjust { duration: 2_000_000 });
        adj.color.exposure = 0.5;
        p.place(adj, 0);
        let mut top = full_shape(3, 0, [100, 100, 100, 255]);
        if let ItemKind::Shape { shape, .. } = &mut top.kind {
            shape.w = 0.5;
            shape.h = 0.5;
        }
        p.tracks.insert(0, crate::vedit::project::Track { id: 99, items: vec![top], ..Default::default() });
        let f = compose(&p, 500_000, 64, 36, &mut s);
        assert_eq!(at(&f, 32, 18)[0], 100);
    }

    #[test]
    fn animations_move_and_fade() {
        use crate::vedit::project::{Anim, AnimKind};
        let mut it = full_shape(1, 0, [255, 255, 255, 255]);
        it.anim_in = Some(Anim { kind: AnimKind::SlideLeft, duration: 500_000 });
        it.anim_out = Some(Anim { kind: AnimKind::Fade, duration: 500_000 });
        let m = mods_at(&it, Roles::default(), 0, 100.0, 100.0);
        assert!(m.op < 0.01 && m.dx > 20.0);
        let m = mods_at(&it, Roles::default(), 1_000_000, 100.0, 100.0);
        assert_eq!((m.op, m.dx), (1.0, 0.0));
        let m = mods_at(&it, Roles::default(), 1_750_000, 100.0, 100.0);
        assert!((m.op - 0.5).abs() < 0.01);
        let mut t = Item::new(2, 0, ItemKind::Text { text: "abcd".into(), style: Default::default(), duration: 2_000_000 });
        t.anim_in = Some(Anim { kind: AnimKind::Typewriter, duration: 1_000_000 });
        assert_eq!(mods_at(&t, Roles::default(), 500_000, 100.0, 100.0).letters, 2);
    }
}
