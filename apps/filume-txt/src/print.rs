//! Impressão: a mesma diagramação da tela (linhas, quebra e células) numa folha,
//! desenhada na resolução da impressora e entregue ao spooler pelo núcleo.

use crate::md::{Body, Page};
use crate::raster::Raster;
use crate::read::{self, Ink, Laid};
use crate::view::{paint_row, Cells, Line};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect};
use filume_core::print as pr;
use ropey::Rope;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Resolução das folhas mandadas à impressora.
const DPI: i32 = 300;
const MM: f32 = 72.0 / 25.4;

#[derive(Clone, PartialEq, Debug)]
pub struct Opts {
    pub printer: String,
    pub copies: i32,
    pub paper: usize,
    pub landscape: bool,
    /// Tamanho da letra e margem, em pontos e milímetros.
    pub size: f32,
    pub margin: f32,
    pub header: bool,
    /// Vazio = todas; senão "1-3, 5".
    pub range: String,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { printer: String::new(), copies: 1, paper: 0, landscape: false, size: 10.0, margin: 18.0, header: true, range: String::new() }
    }
}

impl Opts {
    /// Folha em pontos, já deitada quando for o caso.
    fn sheet(&self) -> egui::Vec2 {
        let (_, w, h) = pr::PAPERS[self.paper.min(3)];
        if self.landscape { vec2(h, w) * MM } else { vec2(w, h) * MM }
    }
    fn body(&self) -> Rect {
        let m = self.margin * MM;
        let r = Rect::from_min_size(pos2(0.0, 0.0), self.sheet()).shrink(m);
        if self.header { Rect::from_min_max(r.min + vec2(0.0, 22.0), r.max) } else { r }
    }
}

/// O que vai para o papel: o texto do arquivo ou a leitura do Markdown.
#[derive(Clone)]
pub enum Paper {
    Text(Rope),
    Page(Arc<Page>, Option<PathBuf>),
}

impl Paper {
    fn rope(&self) -> &Rope {
        match self {
            Paper::Text(t) => t,
            Paper::Page(p, _) => &p.plain,
        }
    }
}

/// Páginas pedidas, de 1 a `n`. `None` se o texto não fizer sentido.
pub fn parse_range(s: &str, n: usize) -> Option<Vec<usize>> {
    if s.trim().is_empty() {
        return Some((1..=n).collect());
    }
    let mut v = Vec::new();
    for part in s.split([',', ';']) {
        let part = part.trim();
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim().parse().ok()?, if b.trim().is_empty() { n } else { b.trim().parse().ok()? }),
            None => (part.parse().ok()?, part.parse().ok()?),
        };
        if a == 0 || a > b {
            return None;
        }
        v.extend((a..=b.min(n)).filter(|p| !v.contains(p)).collect::<Vec<_>>());
    }
    (!v.is_empty()).then_some(v)
}

/// Desenha folhas fora da tela, com contexto e atlas próprios.
pub struct Press {
    ctx: egui::Context,
    raster: Raster,
    ppp: f32,
    pub opts: Opts,
    cells: Cells,
    cw: f32,
    row: f32,
    /// Imagens do documento: textura e tamanho natural.
    pics: HashMap<String, Option<(egui::TextureHandle, egui::Vec2)>>,
}

impl Press {
    pub fn new(opts: Opts, dpi: f32) -> Press {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::current());
        let mut p = Press { ctx, raster: Raster::default(), ppp: dpi / 72.0, opts, cells: Cells::default(), cw: 1.0, row: 1.0, pics: HashMap::new() };
        // o primeiro quadro só mede a letra
        let font = p.font();
        let mut m = (1.0, 1.0);
        p.frame(|ctx| m = ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font) * 1.15)));
        (p.cw, p.row) = m;
        p
    }
    /// Traz as fontes que o texto pede além das de sempre.
    fn fonts_for(&mut self, t: &Rope) {
        let font = self.font();
        self.frame(|_| ());
        crate::fonts::for_text(&self.ctx, &font, t);
        self.frame(|_| ());
    }
    fn font(&self) -> FontId {
        FontId::monospace(self.opts.size)
    }
    fn grid(&self) -> (usize, usize) {
        let b = self.opts.body().size();
        (((b.x / self.cw) as usize).max(8), ((b.y / self.row) as usize).max(1))
    }
    fn frame(&mut self, mut draw: impl FnMut(&egui::Context)) -> egui::FullOutput {
        self.frame_with(|_, c| draw(c))
    }
    fn frame_with(&mut self, mut draw: impl FnMut(&mut Press, &egui::Context)) -> egui::FullOutput {
        let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.opts.sheet())), max_texture_side: Some(4096), ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.ppp);
        let ctx = self.ctx.clone();
        let out = ctx.run(input, |c| draw(self, c));
        self.raster.update(&out.textures_delta);
        out
    }

    /// Folha da leitura na largura do papel, e as alturas em que ela pode ser cortada.
    fn lay(&mut self, g: &Page, dir: &Option<PathBuf>, i: usize) -> (Laid, Vec<f32>) {
        let (leaf, body) = (&g.leaves[i], self.opts.body());
        let mut size = None;
        if let Body::Image { src, .. } = &leaf.body {
            if !self.pics.contains_key(src) {
                // uma folha tem poucas imagens; as antigas liberam memória
                if self.pics.len() > 12 {
                    self.pics.clear();
                }
                let px = (body.width() * self.ppp) as usize;
                let t = read::local(dir.as_deref(), src).and_then(|p| read::picture(&p, px)).map(|(i, z)| (self.ctx.load_texture(src, i, egui::TextureOptions::LINEAR), z));
                self.pics.insert(src.clone(), t);
            }
            // pixels a 96 por polegada, como nos navegadores, e nunca mais alta que a folha
            size = self.pics[src].as_ref().map(|t| {
                let z = t.1 * 0.75;
                z * (body.width() / z.x).min(body.height() * 0.9 / z.y).min(1.0)
            });
        }
        let l = read::lay(&self.ctx.layer_painter(egui::LayerId::background()), leaf, &Ink::paper(self.opts.size), body.width(), size);
        let mut v = vec![0.0];
        v.extend(l.breaks(leaf));
        v.push(l.h);
        (l, v)
    }

    /// Primeira (folha, corte) de cada página da leitura.
    fn paginate_page(&mut self, g: &Page, dir: &Option<PathBuf>, cancel: &AtomicBool) -> Vec<(usize, usize)> {
        let high = self.opts.body().height();
        let (mut v, mut y) = (vec![(0, 0)], 0.0);
        for i in 0..g.leaves.len() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let (l, cuts) = self.lay(g, dir, i);
            // título não fica sozinho no pé da página
            let title = matches!(g.leaves[i].body, Body::Text { level: 1.., .. });
            if title && y > 0.0 && y + l.h + self.opts.size * 4.0 > high {
                v.push((i, 0));
                y = 0.0;
            }
            for (k, w) in cuts.windows(2).enumerate() {
                if y > 0.0 && y + w[1] - w[0] > high {
                    v.push((i, k));
                    y = 0.0;
                }
                // no alto da página o espaço de cima não conta
                y += w[1] - if y == 0.0 && k == 0 { l.top() } else { w[0] };
            }
        }
        v
    }

    fn draw_page(&mut self, g: &Page, dir: &Option<PathBuf>, at: (usize, usize), end: Option<(usize, usize)>) {
        let body = self.opts.body();
        let ink = Ink::paper(self.opts.size);
        let (mut i, mut k, mut y) = (at.0, at.1, body.top());
        while i < g.leaves.len() && end.is_none_or(|e| (i, k) < e) {
            let (l, cuts) = self.lay(g, dir, i);
            let from = if k == 0 && y == body.top() { l.top() } else { cuts[k] };
            let to = match end {
                Some(e) if e.0 == i => cuts[e.1],
                _ => l.h,
            };
            let tex = if let Body::Image { src, .. } = &g.leaves[i].body { self.pics[src].as_ref().map(|t| &t.0) } else { None };
            let clip = Rect::from_min_max(pos2(0.0, y), pos2(self.opts.sheet().x, y + to - from));
            let p = self.ctx.layer_painter(egui::LayerId::background()).with_clip_rect(clip);
            read::draw(&p, &g.leaves[i], if y > body.top() { i.checked_sub(1).map(|i| &g.leaves[i]) } else { None }, &l, &ink, pos2(body.left(), y - from), tex);
            y += to - from;
            (i, k) = (i + 1, 0);
        }
    }

    pub fn paginate(&mut self, t: &Paper, cancel: &AtomicBool) -> Vec<(usize, usize)> {
        match t {
            Paper::Text(t) => self.paginate_text(t, cancel),
            Paper::Page(g, dir) => self.paginate_page(g, dir, cancel),
        }
    }

    /// Primeira (linha, faixa) de cada página.
    fn paginate_text(&self, t: &Rope, cancel: &AtomicBool) -> Vec<(usize, usize)> {
        let (cols, rows) = self.grid();
        let font = self.font();
        let w = |c: char| self.cells.of(&self.ctx, &font, c);
        let mut lines = t.len_lines();
        // a linha vazia depois da última quebra não ganha uma folha só para ela
        if lines > 1 && t.line(lines - 1).len_chars() == 0 {
            lines -= 1;
        }
        let (mut v, mut room) = (vec![(0, 0)], rows);
        for l in 0..lines {
            if l % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                break;
            }
            // linha curta: uma faixa, sem precisar quebrar
            let n = if t.line(l).len_bytes() <= cols / 4 { 1 } else { Line::new(t, l, Some(cols), &w).count() };
            for r in 0..n {
                if room == 0 {
                    v.push((l, r));
                    room = rows;
                }
                room -= 1;
            }
        }
        v
    }

    /// Página pronta, em 0xRRGGBB.
    pub fn page(&mut self, t: &Paper, pages: &[(usize, usize)], title: &str, no: usize) -> (usize, usize, Vec<u32>) {
        let (at, total) = (pages[no - 1], pages.len());
        let (cols, rows) = self.grid();
        let (font, body, cw, row, header) = (self.font(), self.opts.body(), self.cw, self.row, self.opts.header);
        let cells = std::mem::take(&mut self.cells);
        let (doc, end) = (t.clone(), pages.get(no).copied());
        let out = self.frame_with(|me, ctx| {
            let p = ctx.layer_painter(egui::LayerId::background());
            let w = |c: char| cells.of(ctx, &font, c);
            let ink = Color32::BLACK;
            if header {
                let y = body.top() - 16.0;
                let small = filume_ui::theme::font(8.5);
                let right = p.text(pos2(body.right(), y), Align2::RIGHT_CENTER, format!("{no} de {total}"), small.clone(), ink);
                let clip = Rect::from_min_max(pos2(body.left(), y - 10.0), pos2(right.left() - 12.0, y + 10.0));
                p.with_clip_rect(clip).text(pos2(body.left(), y), Align2::LEFT_CENTER, title, small, ink);
                p.hline(body.x_range(), body.top() - 7.0, egui::Stroke::new(0.5_f32, Color32::from_gray(120)));
            }
            let t = match &doc {
                Paper::Text(t) => t,
                Paper::Page(g, dir) => return me.draw_page(g, dir, at, end),
            };
            let (mut l, mut r) = at;
            let mut y = body.top();
            for _ in 0..rows {
                if l >= t.len_lines() {
                    break;
                }
                let line = Line::new(t, l, Some(cols), &w);
                paint_row(&p, t, &line, r, 0, cols + 1, pos2(body.left(), y), cw, row, &font, ink, &w);
                y += row;
                r += 1;
                if r >= line.count() {
                    (l, r) = (l + 1, 0);
                }
            }
        });
        self.cells = cells;
        let prims = self.ctx.tessellate(out.shapes, self.ppp);
        let px = self.opts.sheet() * self.ppp;
        let (w, h) = (px.x.round() as usize, px.y.round() as usize);
        let mut buf = vec![0u32; w * h];
        self.raster.paint(&mut buf, w, h, self.ppp, Color32::WHITE, &prims);
        self.raster.free(&out.textures_delta);
        (w, h, buf)
    }
}

fn rgba(px: &[u32]) -> Vec<u8> {
    px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect()
}

#[derive(Default, Clone)]
pub struct Progress(Arc<Mutex<(usize, usize, Option<Result<usize, String>>)>>, pub Arc<AtomicBool>);

impl Progress {
    pub fn get(&self) -> (usize, usize, Option<Result<usize, String>>) {
        self.0.lock().unwrap().clone()
    }
}

/// Imprime em segundo plano.
pub fn start(ctx: egui::Context, t: Paper, title: String, o: Opts) -> Progress {
    let p = Progress::default();
    let q = p.clone();
    std::thread::spawn(move || {
        let r = run(&t, &title, &o, &q, &ctx);
        q.0.lock().unwrap().2 = Some(r);
        ctx.request_repaint();
    });
    p
}

fn run(t: &Paper, title: &str, o: &Opts, prog: &Progress, ctx: &egui::Context) -> Result<usize, String> {
    let dpi = DPI;
    let mut press = Press::new(o.clone(), dpi as f32);
    press.fonts_for(t.rope());
    let pages = press.paginate(t, &prog.1);
    let want = parse_range(&o.range, pages.len()).ok_or("Páginas inválidas")?;
    let s = pr::Settings { copies: o.copies, collate: 1, duplex: 0, color: 0, landscape: 0, paper: o.paper as i32, dpi };
    let mut job = pr::Job::begin(&o.printer, title, &s, &[])?;
    for (i, n) in want.iter().enumerate() {
        if prog.1.load(Ordering::Relaxed) {
            // sem `finish`, o núcleo descarta o trabalho
            return Err("Impressão cancelada".into());
        }
        (prog.0.lock().unwrap().0, prog.0.lock().unwrap().1) = (i + 1, want.len());
        ctx.request_repaint();
        let (w, h, px) = press.page(t, &pages, title, *n);
        let img = filume_core::Image::from_rgba(w as u32, h as u32, &rgba(&px))?;
        // toda folha sai em pé, como no FiPDF: o giro não depende do driver
        let img = if o.landscape { img.rotate(3)? } else { img };
        job.page(&img)?;
    }
    job.finish()?;
    Ok(want.len())
}

/// Altura da folha na prévia, em pontos da tela.
const PREVIEW: f32 = 356.0;

/// Reduz a um terço pela média de cada bloco de 3 × 3.
fn third(w: usize, h: usize, px: &[u32]) -> egui::ColorImage {
    let (tw, th) = (w / 3, h / 3);
    let mut out = Vec::with_capacity(tw * th);
    for y in 0..th {
        for x in 0..tw {
            let mut s = [0u32; 3];
            for p in (0..9).map(|i| px[(y * 3 + i / 3) * w + x * 3 + i % 3]) {
                s = [s[0] + (p >> 16 & 255), s[1] + (p >> 8 & 255), s[2] + (p & 255)];
            }
            out.push(Color32::from_rgb((s[0] / 9) as u8, (s[1] / 9) as u8, (s[2] / 9) as u8));
        }
    }
    egui::ColorImage::new([tw, th], out)
}

/// Prévia e contagem de páginas, refeitas quando as opções mudam.
#[derive(Default)]
pub struct Preview {
    key: Option<(Opts, usize)>,
    slot: Arc<Mutex<Option<(u64, usize, egui::ColorImage)>>>,
    serial: u64,
    cancel: Arc<AtomicBool>,
    pub pages: Option<usize>,
    pub texture: Option<egui::TextureHandle>,
}

impl Preview {
    pub fn update(&mut self, ctx: &egui::Context, t: &Paper, title: &str, o: &Opts, page: usize) {
        if let Some((n, pages, img)) = self.slot.lock().unwrap().take() {
            if n == self.serial {
                self.pages = Some(pages);
                self.texture = Some(ctx.load_texture("previa", img, egui::TextureOptions::LINEAR));
            }
        }
        // impressora, cópias e intervalo não mudam o desenho
        let key = (Opts { printer: String::new(), copies: 1, range: String::new(), ..o.clone() }, page);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let same = self.key.as_ref().is_some_and(|k| k.0 == key.0);
        if !same {
            self.pages = None;
        }
        self.key = Some(key.clone());
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.serial += 1;
        let (n, slot, cancel, t, title, ctx) = (self.serial, self.slot.clone(), self.cancel.clone(), t.clone(), title.to_string(), ctx.clone());
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            // três pontos por ponto da tela em cada sentido; a média sai suave
            let want = 72.0 * PREVIEW * ctx.pixels_per_point() / key.0.sheet().y;
            // a leitura quebra as linhas conforme a resolução: a prévia usa a do papel
            let page = matches!(t, Paper::Page(..));
            let dpi = if page { DPI as f32 } else { 3.0 * want };
            let mut p = Press::new(key.0, dpi);
            p.fonts_for(t.rope());
            let pages = p.paginate(&t, &cancel);
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let i = key.1.min(pages.len() - 1);
            let (w, h, px) = p.page(&t, &pages, &title, i + 1);
            *slot.lock().unwrap() = Some((n, pages.len(), if page { read::shrink(w, h, &rgba(&px), (w as f32 * want / dpi) as usize) } else { third(w, h, &px) }));
            ctx.request_repaint();
        });
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Usado nos testes: que faixas uma página cobre.
#[cfg(test)]
fn covered(p: &Press, t: &Rope, pages: &[(usize, usize)]) -> Vec<std::ops::Range<usize>> {
    let font = p.font();
    let w = |c: char| p.cells.of(&p.ctx, &font, c);
    let (cols, rows) = p.grid();
    pages
        .iter()
        .map(|&(mut l, mut r)| {
            let a = Line::new(t, l, Some(cols), &w).row(r).start;
            let mut b = a;
            for _ in 0..rows {
                if l >= t.len_lines() {
                    break;
                }
                let line = Line::new(t, l, Some(cols), &w);
                b = line.row(r).end;
                r += 1;
                if r >= line.count() {
                    (l, r) = (l + 1, 0);
                }
            }
            a..b
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("", 3), Some(vec![1, 2, 3]));
        assert_eq!(parse_range("2-, 1", 4), Some(vec![2, 3, 4, 1]));
        assert_eq!(parse_range("1-2,2-3", 9), Some(vec![1, 2, 3]));
        for bad in ["0", "a", "3-1", "9", "1,,2"] {
            assert_eq!(parse_range(bad, 5), None, "{bad}");
        }
    }

    #[test]
    fn pages_cover_the_text_without_gaps() {
        let line = "Uma linha comprida o bastante para passar da margem direita da folha e continuar na faixa de baixo, com acentuação.";
        let t = Rope::from_str(&(0..200).map(|i| if i % 3 == 0 { format!("{line} {i}\r\n") } else { format!("{i}\r\n") }).collect::<String>());
        for landscape in [false, true] {
            let mut p = Press::new(Opts { landscape, ..Default::default() }, 100.0);
            let pages = p.paginate_text(&t, &AtomicBool::new(false));
            assert!(pages.len() > 3);
            let c = covered(&p, &t, &pages);
            for w in c.windows(2) {
                // entre uma página e outra só pode haver a quebra de linha
                assert!(t.slice(w[0].end..w[1].start).chars().all(|c| c == '\r' || c == '\n'));
            }
            assert_eq!(t.slice(c.last().unwrap().end..).to_string().trim_end(), "", "sobrou texto fora das folhas");
            // a prévia (outra resolução) tem de quebrar as páginas nos mesmos lugares
            for dpi in [88.0, 300.0] {
                let q = Press::new(Opts { landscape, ..Default::default() }, dpi);
                assert_eq!(q.paginate_text(&t, &AtomicBool::new(false)), pages, "{dpi}");
            }
            // desenho: margem limpa, texto dentro
            let (w, h, px) = p.page(&Paper::Text(t.clone()), &pages, "título.txt", 2);
            assert_eq!(w > h, landscape);
            let m = (p.opts.margin * MM * p.ppp) as usize - 3;
            let dark = |x: usize, y: usize| px[y * w + x] & 255 < 128;
            assert!((0..h).all(|y| (0..m).all(|x| !dark(x, y) && !dark(w - 1 - x, y))));
            assert!((0..m).all(|y| (0..w).all(|x| !dark(x, y) && !dark(x, h - 1 - y))));
            assert!(px.iter().filter(|c| *c & 255 < 128).count() > 2000);
            if let Ok(d) = std::env::var("FITXT_PREVIA") {
                filume_core::Image::from_rgba(w as u32, h as u32, &rgba(&px)).unwrap().save(std::path::Path::new(&format!("{d}/folha-{landscape}.png")), filume_core::ImageFormat::Png, 0).unwrap();
            }
        }
    }

    /// Cada faixa da leitura sai uma vez só, na ordem, e cabe na folha.
    #[test]
    fn reading_pages_cover_the_document() {
        let s: String = (0..120).map(|i| match i % 6 {
            0 => format!("## Título {i}\n\n"),
            1 => format!("```rust\n{}```\n\n", "let x = 1;\n".repeat(i)),
            2 => format!("| a | b |\n|--|--|\n{}\n", "| um | dois |\n".repeat(i % 30)),
            3 => "> citação longa ".repeat(i) + "\n\n",
            _ => format!("Texto {i} {}\n\n", "com muitas palavras ".repeat(i * 2)),
        }).collect();
        let g = Arc::new(crate::md::parse(&s));
        for landscape in [false, true] {
            let mut p = Press::new(Opts { landscape, ..Default::default() }, 100.0);
            let doc = Paper::Page(g.clone(), None);
            let pages = p.paginate(&doc, &AtomicBool::new(false));
            assert!(pages.len() > 10 && pages.windows(2).all(|w| w[0] < w[1]));
            let high = p.opts.body().height();
            for (n, a) in pages.iter().enumerate() {
                let end = pages.get(n + 1).copied().unwrap_or((g.leaves.len(), 0));
                let (mut y, mut i, mut k) = (0.0, a.0, a.1);
                while (i, k) < end {
                    let (l, cuts) = p.lay(&g, &None, i);
                    let to = if end.0 == i { cuts[end.1] } else { l.h };
                    y += to - if y == 0.0 && k == 0 { l.top() } else { cuts[k] };
                    (i, k) = (i + 1, 0);
                }
                assert!(y <= high + 0.5, "página {n}: {y} de {high}");
                let title = |i: usize| matches!(g.leaves[i].body, Body::Text { level: 1.., .. });
                assert!(end.1 > 0 || end.0 == g.leaves.len() || !title(end.0 - 1), "título sozinho no fim da página {n}");
            }
            let (w, h, px) = p.page(&doc, &pages, "a.md", 2);
            let m = (p.opts.margin * MM * p.ppp) as usize - 3;
            assert!((0..h).all(|y| (0..m).all(|x| px[y * w + x] & 255 > 128 && px[y * w + w - 1 - x] & 255 > 128)));
            if let Ok(d) = std::env::var("FITXT_PREVIA") {
                filume_core::Image::from_rgba(w as u32, h as u32, &rgba(&px)).unwrap().save(std::path::Path::new(&format!("{d}/leitura-{landscape}.png")), filume_core::ImageFormat::Png, 0).unwrap();
            }
        }
    }
}
