//! Leitura do Markdown: desenha as folhas de `md`, medindo só as que aparecem.
//! A posição é "folha e quantos pontos dela já passaram", não uma altura
//! absoluta: assim nada pula quando a altura estimada de algo distante muda.

use crate::lang::{Class, CLASSES};
use crate::md::{self, Body, Leaf, Marker, Pad, Page, Quote, Side, Span, Style};
use crate::view::{bar, BAR};
use egui::text::{CCursor, LayoutJob, TextFormat, TextWrapping};
use egui::{pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Event, EventFilter, FontFamily, FontId, Galley, Key, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use filume_ui::theme::{self, font, font_semibold};
use filume_ui::icons;
use ropey::Rope;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Coluna de leitura, em larguras de letra.
const COLUMN: f32 = 52.0;
/// Até aqui a página é refeita no mesmo quadro.
const INSTANT: usize = 256 << 10;
const PICTURES: usize = 40;

/// Cores e medidas do desenho: da tela ou do papel.
#[derive(Clone, PartialEq)]
pub struct Ink {
    pub text: Color32,
    pub muted: Color32,
    pub link: Color32,
    pub line: Color32,
    pub code_bg: Color32,
    pub head_bg: Color32,
    pub layer: Color32,
    pub on_primary: Color32,
    pub code: Option<[Color32; CLASSES]>,
    /// Nota, dica, importante, atenção, cuidado.
    pub notes: [Color32; 5],
    pub size: f32,
}

impl Ink {
    pub fn screen(p: &theme::Palette, code: Option<[Color32; CLASSES]>, size: f32) -> Ink {
        let c = crate::code_colors(p);
        Ink {
            text: p.text,
            muted: p.text_muted,
            link: p.primary,
            line: p.outline_soft,
            code_bg: theme::mix(p.layer, p.text, 0.055),
            head_bg: theme::mix(p.layer, p.primary, 0.10),
            layer: p.layer,
            on_primary: p.on_primary,
            code,
            notes: [c[Class::Func as usize], c[Class::Add as usize], c[Class::Keyword as usize], c[Class::Number as usize], c[Class::Error as usize]],
            size: size * 1.08,
        }
    }
    pub fn paper(size: f32) -> Ink {
        let g = Color32::from_gray;
        Ink { text: g(0), muted: g(70), link: g(0), line: g(170), code_bg: g(242), head_bg: g(232), layer: g(255), on_primary: g(255), code: None, notes: [g(40); 5], size }
    }
    fn note(&self, q: Quote) -> Color32 {
        match q {
            Quote::Plain => self.line,
            q => self.notes[q as usize - 1],
        }
    }
}

struct Part {
    at: Vec2,
    galley: Arc<Galley>,
    /// Primeiro caractere, contado do começo da folha.
    start: usize,
}

/// Uma folha medida.
pub struct Laid {
    pub h: f32,
    /// Onde o conteúdo começa: depois do espaço e dos recuos.
    top: f32,
    left: f32,
    right: f32,
    parts: Vec<Part>,
    /// Código em linha, por texto: ganha um fundo da altura das letras.
    codes: Vec<(usize, Range<usize>)>,
    used: u64,
}

impl Laid {
    /// Meio das letras minúsculas da primeira linha: o marcador fica ali.
    fn middle(&self, s: f32) -> f32 {
        self.parts.first().map_or(self.top + s * 0.75, |p| p.at.y + p.galley.rows.first().map_or(s * 0.75, |r| r.pos.y + baseline(r) - s * 0.33))
    }

    pub fn top(&self) -> f32 {
        self.top
    }

    /// Alturas em que dá para cortar a folha entre duas páginas.
    pub fn breaks(&self, leaf: &Leaf) -> Vec<f32> {
        match (&leaf.body, self.parts.first()) {
            (Body::Text { .. } | Body::Code { .. }, Some(p)) => p.galley.rows.iter().skip(1).map(|r| p.at.y + r.pos.y).collect(),
            _ => vec![],
        }
    }
}

fn layout(p: &Painter, spans: &[Span], ink: &Ink, base: FontId, color: Color32, width: f32, side: Side) -> Arc<Galley> {
    let mut job = LayoutJob { wrap: TextWrapping { max_width: width.max(20.0), ..Default::default() }, halign: [Align::Min, Align::Center, Align::Max][side as usize], ..Default::default() };
    let tall = (base.size * 1.5).round();
    for s in spans {
        let st = s.style;
        let mut f = base.clone();
        if st.bold {
            f = font_semibold(f.size);
        }
        if st.code {
            f = FontId::new(f.size * 0.93, FontFamily::Monospace);
        }
        if st.small {
            f.size *= 0.78;
        }
        let c = match (s.link.is_some(), st.accent) {
            (_, Some(q)) => ink.note(q),
            (true, _) if !st.chip => ink.link,
            _ if st.chip => ink.muted,
            _ => color,
        };
        let line = Stroke::new(1.0_f32, c);
        job.append(&s.text, 0.0, TextFormat {
            font_id: f,
            color: c,
            italics: st.italic,
            strikethrough: if st.strike { line } else { Stroke::NONE },
            line_height: Some(tall),
            valign: if st.small { Align::TOP } else { Align::BOTTOM },
            ..Default::default()
        });
    }
    if spans.is_empty() {
        job.append(" ", 0.0, TextFormat { font_id: base, line_height: Some(tall), ..Default::default() });
    }
    need(p, &job.text, &job.sections);
    p.layout_job(job)
}

/// Pede as fontes das letras que as atuais não têm.
fn need(p: &Painter, text: &str, sections: &[egui::text::LayoutSection]) {
    if text.is_ascii() {
        return;
    }
    for s in sections {
        for c in text[s.byte_range.clone()].chars().filter(|c| *c as u32 > 0x24f && !c.is_whitespace()) {
            if !p.fonts_mut(|f| f.has_glyph(&s.format.font_id, c)) {
                crate::fonts::miss(c);
            }
        }
    }
}

fn pads(leaf: &Leaf, size: f32, width: f32) -> f32 {
    let w: f32 = leaf.pads.iter().map(|p| if matches!(p, Pad::Item) { size * 1.8 } else { size * 1.25 }).sum();
    w.min(width * 0.6)
}

/// Larguras das colunas: a natural se couber; senão, as largas cedem primeiro.
fn columns(natural: &[f32], room: f32) -> Vec<f32> {
    if natural.iter().sum::<f32>() <= room {
        return natural.to_vec();
    }
    let mut order: Vec<usize> = (0..natural.len()).collect();
    order.sort_by(|a, b| natural[*a].total_cmp(&natural[*b]));
    let (mut left, mut out) = (room, vec![0.0; natural.len()]);
    for (i, c) in order.iter().enumerate() {
        out[*c] = natural[*c].min(left / (natural.len() - i) as f32);
        left -= out[*c];
    }
    out
}

/// Mede e diagrama uma folha na largura dada. `pic` é o tamanho da imagem.
pub fn lay(p: &Painter, leaf: &Leaf, ink: &Ink, width: f32, pic: Option<Vec2>) -> Laid {
    let s = ink.size;
    let left = pads(leaf, s, width);
    let room = (width - left).max(40.0);
    let top = (leaf.gap * s).round();
    let mut l = Laid { h: top, top, left, right: width, parts: vec![], codes: vec![], used: 0 };
    match &leaf.body {
        Body::Text { level, spans } => {
            let f = match level {
                0 => font(s),
                n => font_semibold(s * [1.95, 1.55, 1.28, 1.12, 1.0, 0.92][*n as usize - 1]),
            };
            let color = if *level == 6 || leaf.pads.iter().any(|p| matches!(p, Pad::Quote(_, Quote::Plain))) { ink.muted } else { ink.text };
            let g = layout(p, spans, ink, f, color, room, Side::Left);
            l.h += g.size().y;
            l.parts.push(Part { at: vec2(left, top), galley: g, start: 0 });
        }
        Body::Code { text, classes, first, last, .. } => {
            let f = FontId::monospace(s * 0.93);
            let pad = s * 0.9;
            let mut job = LayoutJob { wrap: TextWrapping { max_width: room - 2.0 * pad, ..Default::default() }, ..Default::default() };
            let tall = Some((f.size * 1.45).round());
            let mut put = |t: &str, c: Color32| job.append(t, 0.0, TextFormat { font_id: f.clone(), color: c, line_height: tall, ..Default::default() });
            match &ink.code {
                Some(cores) if !classes.is_empty() => {
                    let mut it = text.char_indices().map(|x| x.0).chain([text.len()]);
                    let mut a = it.next().unwrap_or(0);
                    for (n, c) in classes {
                        let b = it.nth(n - 1).unwrap_or(text.len());
                        put(&text[a..b], cores[*c as usize]);
                        a = b;
                    }
                    put(&text[a..], ink.text);
                }
                _ => put(text, ink.text),
            }
            need(p, &job.text, &job.sections);
            let g = p.layout_job(job);
            let t = top + if *first { pad * 0.8 } else { 0.0 };
            l.h = t + g.size().y + if *last { pad * 0.8 } else { 0.0 };
            l.parts.push(Part { at: vec2(left + pad, t), galley: g, start: 0 });
        }
        Body::Row { table, cells, head, .. } => {
            let pad = vec2(s * 0.8, s * 0.42);
            let f = |bold: bool| if bold { font_semibold(s * 0.95) } else { font(s * 0.95) };
            let natural: Vec<f32> = table.widest.iter().map(|v| v.iter().map(|c| layout(p, c, ink, f(true), ink.text, f32::INFINITY, Side::Left).size().x.max(s) + 2.0 * pad.x + 1.0).fold(0.0, f32::max)).collect();
            let w = columns(&natural, room);
            let (mut x, mut start, mut high) = (left, 0, 0.0_f32);
            for (i, c) in cells.iter().enumerate() {
                let side = table.sides.get(i).copied().unwrap_or_default();
                let inner = w[i] - 2.0 * pad.x;
                let g = layout(p, c, ink, f(*head), ink.text, inner, side);
                high = high.max(g.size().y);
                let at = x + pad.x + [0.0, inner / 2.0, inner][side as usize];
                l.parts.push(Part { at: vec2(at, top + pad.y), galley: g, start });
                start += md::text_of(c).chars().count() + 1;
                x += w[i];
            }
            l.right = x;
            l.h += high + 2.0 * pad.y;
        }
        Body::Rule => l.h += 1.0,
        Body::Image { alt, .. } => match pic {
            Some(z) if z.x > 0.0 => l.h += z.y * (room / z.x).min(1.0),
            _ => {
                let name = Span { text: alt.clone(), style: Style::default(), link: None };
                let g = layout(p, &[name], ink, font(s * 0.92), ink.muted, room - s * 4.0, Side::Left);
                l.h += g.size().y + s * 1.6;
                l.parts.push(Part { at: vec2(left + s * 2.8, top + s * 0.8), galley: g, start: 0 });
            }
        },
    }
    l.h = l.h.ceil();
    for (i, spans) in leaf.parts().iter().enumerate() {
        let mut n = 0;
        for s in *spans {
            let len = s.text.chars().count();
            if s.style.code {
                l.codes.push((i, n..n + len));
            }
            n += len;
        }
    }
    l
}

/// Desenha a folha com o alto em `o`. `prev` é a folha de cima: a barra de uma
/// citação passa pelo espaço entre as duas.
pub fn draw(p: &Painter, leaf: &Leaf, prev: Option<&Leaf>, l: &Laid, ink: &Ink, o: Pos2, tex: Option<&egui::TextureHandle>) {
    let s = ink.size;
    let mut x = o.x;
    for (i, pad) in leaf.pads.iter().enumerate() {
        if let Pad::Quote(_, q) = pad {
            let joined = prev.is_some_and(|b| b.pads.get(i) == Some(pad));
            let top = if joined { o.y } else { o.y + l.top };
            p.rect_filled(Rect::from_min_max(pos2(x, top), pos2(x + 3.0, o.y + l.h)), 1.5, ink.note(*q));
        }
        x += if matches!(pad, Pad::Item) { s * 1.8 } else { s * 1.25 };
    }
    let (left, top) = (o.x + l.left, o.y + l.top);
    for (i, r) in &l.codes {
        let q = &l.parts[*i];
        for (r, base) in rects(&q.galley, r.clone()) {
            let c = Rect::from_x_y_ranges(r.x_range().expand(s * 0.12), base - s * 0.98..=base + s * 0.32).translate((o + q.at).to_vec2());
            p.rect_filled(c, CornerRadius::same((s * 0.25) as u8), ink.code_bg);
        }
    }
    if let Some(m) = &leaf.marker {
        let y = o.y + l.middle(s);
        match m {
            Marker::Bullet(d) => {
                let c = pos2(left - s * 0.85, y);
                match d % 3 {
                    0 => p.circle_filled(c, s * 0.17, ink.text),
                    1 => p.circle_stroke(c, s * 0.17, Stroke::new(1.2_f32, ink.text)),
                    _ => p.rect_filled(Rect::from_center_size(c, Vec2::splat(s * 0.3)), 0.0, ink.text),
                };
            }
            Marker::Number(n) => {
                p.text(pos2(left - s * 0.45, y), Align2::RIGHT_CENTER, n, font(s), ink.muted);
            }
            Marker::Task(on, _) => {
                let r = task_box(left, y, s);
                let round = CornerRadius::same((s * 0.2) as u8);
                if *on {
                    p.rect_filled(r, round, ink.link);
                    p.text(r.center(), Align2::CENTER_CENTER, icons::CHECK, font(s * 0.85), ink.on_primary);
                } else {
                    p.rect_stroke(r, round, Stroke::new(1.6_f32, ink.muted), egui::StrokeKind::Inside);
                }
            }
        }
    }
    match &leaf.body {
        Body::Code { first, last, .. } => {
            let r = |on: bool| if on { (s * 0.7) as u8 } else { 0 };
            let c = CornerRadius { nw: r(*first), ne: r(*first), sw: r(*last), se: r(*last) };
            p.rect_filled(Rect::from_min_max(pos2(left, top), pos2(o.x + l.right, o.y + l.h)), c, ink.code_bg);
        }
        Body::Row { head, .. } => {
            let r = Rect::from_min_max(pos2(left, top), pos2(o.x + l.right, o.y + l.h));
            if *head {
                p.rect_filled(r, CornerRadius::same((s * 0.5) as u8), ink.head_bg);
            } else {
                p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0_f32, ink.line));
            }
        }
        Body::Rule => {
            p.hline(left..=o.x + l.right, top + 0.5, Stroke::new(1.0_f32, ink.line));
        }
        Body::Image { .. } => match tex {
            Some(t) if l.parts.is_empty() => {
                let z = t.size_vec2();
                let h = l.h - l.top;
                p.image(t.id(), Rect::from_min_size(pos2(left, top), vec2(z.x / z.y * h, h)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            _ => {
                let r = Rect::from_min_max(pos2(left, top), pos2(o.x + l.right, o.y + l.h));
                p.rect_filled(r, CornerRadius::same((s * 0.7) as u8), ink.code_bg);
                p.text(pos2(r.left() + s * 1.5, r.center().y), Align2::CENTER_CENTER, icons::IMAGE, font(s * 1.3), ink.muted);
            }
        },
        Body::Text { .. } => {}
    }
    for q in &l.parts {
        p.galley(o + q.at, q.galley.clone(), ink.text);
    }
}

fn task_box(left: f32, y: f32, s: f32) -> Rect {
    Rect::from_center_size(pos2(left - s * 0.95, y), Vec2::splat((s * 1.1).round()))
}

fn baseline(r: &egui::epaint::text::PlacedRow) -> f32 {
    r.glyphs.iter().map(|g| g.pos.y).fold(0.0, f32::max)
}

/// Retângulos dos caracteres `r` de um texto diagramado, com a linha de base.
fn rects(g: &Galley, r: Range<usize>) -> Vec<(Rect, f32)> {
    let (mut v, mut n) = (vec![], 0);
    for row in &g.rows {
        let c = row.char_count_excluding_newline();
        let (a, b) = (r.start.max(n), r.end.min(n + c));
        let wide = r.start <= n + c && r.end > n + c && row.ends_with_newline;
        if a < b || wide {
            let x = |i: usize| row.pos.x + row.x_offset(i - n);
            let end = x(b.max(a.min(n + c)));
            let r = Rect::from_min_max(pos2(x(a.min(n + c)), row.pos.y), pos2(end + if wide { 5.0 } else { 0.0 }, row.pos.y + row.size.y));
            v.push((r, row.pos.y + baseline(row)));
        }
        n += row.char_count_including_newline();
    }
    v
}

// ------------------------------------------------------------------ imagens

enum Pic {
    Loading(Receiver<Option<egui::ColorImage>>, Vec2),
    /// Textura e tamanho natural.
    Ready(egui::TextureHandle, Vec2),
    Failed,
}

/// "%20" e afins.
pub fn decode(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).filter(|h| b[i] == b'%' && h.iter().all(u8::is_ascii_hexdigit)).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        bytes.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(bytes).ok()
}

/// Caminho de uma imagem ou link do documento, só dentro do computador:
/// endereço de rede (`\\servidor`) faria o Windows mandar a senha da pessoa.
pub fn local(dir: Option<&Path>, link: &str) -> Option<PathBuf> {
    let s = decode(link.split(['?', '#']).next()?)?;
    let norm = s.replace('\\', "/");
    // "C:/pasta" vale; "http:", "file:", "//servidor" e "/pasta" não
    let drive = norm.len() > 2 && norm.as_bytes()[0].is_ascii_alphabetic() && &norm[1..3] == ":/";
    if norm.is_empty() || norm.starts_with('/') || norm[if drive { 2 } else { 0 }..].contains(':') || norm.contains('\0') || norm.contains("//") {
        return None;
    }
    let p = PathBuf::from(if cfg!(windows) { norm } else { s });
    if p.components().any(|c| matches!(c, Component::Prefix(x) if !matches!(x.kind(), std::path::Prefix::Disk(_)))) {
        return None;
    }
    if p.is_absolute() { Some(p) } else { Some(dir?.join(p)) }
}

/// Reduz pela média: a tela interpola só entre vizinhos e serrilharia.
pub fn shrink(w: usize, h: usize, px: &[u8], tw: usize) -> egui::ColorImage {
    let th = (h * tw / w).max(1);
    if tw >= w {
        return egui::ColorImage::from_rgba_unmultiplied([w, h], px);
    }
    let mut out = Vec::with_capacity(tw * th);
    for y in 0..th {
        let (y0, y1) = (y * h / th, ((y + 1) * h / th).max(y * h / th + 1));
        for x in 0..tw {
            let (x0, x1) = (x * w / tw, ((x + 1) * w / tw).max(x * w / tw + 1));
            let mut s = [0u32; 4];
            for q in y0..y1 {
                for c in px[(q * w + x0) * 4..(q * w + x1) * 4].chunks_exact(4) {
                    let a = c[3] as u32;
                    s = [s[0] + c[0] as u32 * a / 255, s[1] + c[1] as u32 * a / 255, s[2] + c[2] as u32 * a / 255, s[3] + a];
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            out.push(Color32::from_rgba_premultiplied((s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8, (s[3] / n) as u8));
        }
    }
    egui::ColorImage::new([tw, th], out)
}

/// Só os formatos comuns em documentos: os outros (SVG, RAW, HEIC…) triplicariam
/// o executável, e o FiIMG cuida deles.
fn decode_image(d: &[u8]) -> Option<image::RgbaImage> {
    use image::{codecs::*, DynamicImage, ImageDecoder};
    use std::io::Cursor;
    fn go(mut d: impl ImageDecoder) -> Option<image::RgbaImage> {
        let (w, h) = d.dimensions();
        if w as u64 * h as u64 > 120_000_000 {
            return None;
        }
        let o = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut i = DynamicImage::from_decoder(d).ok()?;
        i.apply_orientation(o);
        Some(i.into_rgba8())
    }
    let c = Cursor::new(d);
    match d {
        [0x89, b'P', b'N', b'G', ..] => go(png::PngDecoder::new(c).ok()?),
        [0xff, 0xd8, ..] => go(jpeg::JpegDecoder::new(c).ok()?),
        [b'G', b'I', b'F', ..] => go(gif::GifDecoder::new(c).ok()?),
        [b'R', b'I', b'F', b'F', ..] => go(webp::WebPDecoder::new(c).ok()?),
        [b'B', b'M', ..] => go(bmp::BmpDecoder::new(c).ok()?),
        _ => None,
    }
}

/// Lê uma imagem do computador: pixels prontos e tamanho natural.
pub fn picture(path: &Path, max: usize) -> Option<(egui::ColorImage, Vec2)> {
    let m = std::fs::metadata(path).ok()?;
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if !m.is_file() || m.len() > 64 << 20 || !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "jfif" | "gif" | "webp" | "bmp") {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    // arquivo estragado não derruba o programa
    let i = std::panic::catch_unwind(|| decode_image(&data)).ok()??;
    let (w, h) = (i.width() as usize, i.height() as usize);
    (w > 0 && h > 0).then(|| (shrink(w, h, i.as_raw(), w.min(max)), vec2(w as f32, h as f32)))
}

// ------------------------------------------------------------------ tela

#[derive(Default)]
pub struct Reply {
    pub link: Option<Arc<str>>,
    /// Tarefa clicada: posição do `[ ]` no arquivo e o novo estado.
    pub task: Option<(usize, bool)>,
    pub zoom: f32,
    pub copied: bool,
    /// A pessoa mexeu nesta área agora.
    pub touched: bool,
}

#[derive(Default)]
pub struct Reader {
    page: Arc<Page>,
    /// Revisão do texto que está na página.
    rev: Option<u64>,
    job: Option<(u64, Receiver<Page>)>,
    top: usize,
    off: f32,
    end: bool,
    laid: HashMap<u64, Laid>,
    /// Alturas já medidas, pelo conteúdo: sobrevivem a edições.
    known: HashMap<u64, f32>,
    key: Option<(Ink, f32, u64)>,
    frame: u64,
    pics: HashMap<String, (Pic, u64)>,
    dir: Option<PathBuf>,
    pub sel: Range<usize>,
    /// Ponta fixa da seleção e o que ela abrange (letra, palavra ou parágrafo).
    drag: Option<Range<usize>>,
    grab: f32,
    /// Folhas do último quadro: qual e onde.
    shown: Vec<(usize, Pos2, f32)>,
    want: Option<Goal>,
    down: Option<Pos2>,
}

enum Goal {
    Line(f64),
    Leaf(usize),
    Char(usize),
    End,
}

impl Reader {
    /// Refaz a página se o texto mudou.
    pub fn sync(&mut self, ctx: &egui::Context, text: &Rope, rev: u64) {
        if let Some((n, rx)) = &self.job {
            if let Ok(p) = rx.try_recv() {
                let n = *n;
                self.job = None;
                self.set(p, n);
            }
        }
        if self.rev == Some(rev) || self.job.is_some() || text.len_bytes() > md::MAX {
            return;
        }
        if text.len_bytes() <= INSTANT {
            return self.set(md::parse(&text.to_string()), rev);
        }
        let (tx, rx) = channel();
        let (t, ctx) = (text.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(md::parse(&t.to_string()));
            ctx.request_repaint();
        });
        self.job = Some((rev, rx));
    }

    fn set(&mut self, p: Page, rev: u64) {
        if self.rev.is_some() && self.want.is_none() {
            self.want = Some(Goal::Line(self.line().0));
        }
        if p.plain != self.page.plain {
            self.sel = 0..0;
        }
        self.page = Arc::new(p);
        self.rev = Some(rev);
    }

    pub fn ready(&self) -> bool {
        self.rev.is_some()
    }
    pub fn page(&self) -> &Arc<Page> {
        &self.page
    }
    pub fn rev(&self) -> u64 {
        self.rev.unwrap_or(0)
    }

    /// Linha do arquivo (com fração) no alto da tela, e se o fim está à vista.
    pub fn line(&self) -> (f64, bool) {
        let v = &self.page.leaves;
        let Some(l) = v.get(self.top) else { return (0.0, false) };
        let h = self.known.get(&l.hash).copied().unwrap_or(1.0).max(1.0);
        let next = v[self.top..].iter().map(|x| x.line).find(|n| *n > l.line).unwrap_or(l.line + 1);
        (l.line as f64 + ((self.off / h).clamp(0.0, 0.999) as f64) * (next - l.line) as f64, self.end)
    }
    pub fn go_line(&mut self, l: f64) {
        self.want = Some(Goal::Line(l));
    }
    pub fn go_end(&mut self) {
        self.want = Some(Goal::End);
    }
    pub fn go_leaf(&mut self, i: usize) {
        self.want = Some(Goal::Leaf(i));
    }
    /// Seleciona e traz para a tela.
    pub fn reveal(&mut self, r: Range<usize>) {
        self.want = Some(Goal::Char(r.start));
        self.sel = r;
    }
    /// Título em que a leitura está.
    pub fn section(&self) -> Option<usize> {
        let n = self.page.heads.partition_point(|h| h.leaf <= self.top + (self.off > 0.0) as usize);
        if self.end && self.page.heads.last().is_some_and(|h| self.shown.iter().any(|s| s.0 == h.leaf)) {
            return Some(self.page.heads.len() - 1);
        }
        n.checked_sub(1)
    }

    pub fn selected(&self) -> String {
        md::clean(&self.page.plain.slice(self.sel.clone()).to_string())
    }
    pub fn select_all(&mut self) {
        self.sel = 0..self.page.plain.len_chars();
    }

    fn pic(&mut self, ctx: &egui::Context, src: &str) -> Option<Vec2> {
        if !self.pics.contains_key(src) {
            let (tx, rx) = channel();
            let (path, c) = (local(self.dir.as_deref(), src), ctx.clone());
            // o tamanho natural vem junto, na própria imagem
            std::thread::spawn(move || {
                let _ = tx.send(path.and_then(|p| picture(&p, 1640)).map(|(mut i, z)| {
                    i.source_size = z;
                    i
                }));
                c.request_repaint();
            });
            self.pics.insert(src.into(), (Pic::Loading(rx, Vec2::ZERO), self.frame));
        }
        let e = self.pics.get_mut(src)?;
        e.1 = self.frame;
        if let Pic::Loading(rx, _) = &e.0 {
            match rx.try_recv() {
                Ok(Some(i)) => {
                    let z = i.source_size;
                    e.0 = Pic::Ready(ctx.load_texture(src, i, egui::TextureOptions::LINEAR), z);
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => e.0 = Pic::Failed,
                Err(_) => {}
            }
        }
        match &e.0 {
            Pic::Ready(_, z) | Pic::Loading(_, z) => Some(*z),
            Pic::Failed => None,
        }
    }

    /// Altura da folha, medindo agora se for preciso.
    fn measure(&mut self, p: &Painter, i: usize, ink: &Ink, w: f32) -> f32 {
        let page = self.page.clone();
        let leaf = &page.leaves[i];
        let pic = if let Body::Image { src, .. } = &leaf.body { self.pic(p.ctx(), src) } else { None };
        if let Some(l) = self.laid.get_mut(&leaf.hash) {
            // imagem que acabou de chegar muda de altura
            if !matches!(leaf.body, Body::Image { .. }) || l.parts.is_empty() == pic.is_some_and(|z| z.x > 0.0) {
                l.used = self.frame;
                return l.h;
            }
        }
        let mut l = lay(p, leaf, ink, w, pic);
        l.used = self.frame;
        let h = l.h;
        self.known.insert(leaf.hash, h);
        self.laid.insert(leaf.hash, l);
        h
    }

    fn guess(&self, l: &Leaf, ink: &Ink, w: f32) -> f32 {
        if let Some(h) = self.known.get(&l.hash) {
            return *h;
        }
        let (s, chars) = (ink.size, l.plain.len() as f32);
        let rows = |per: f32, tall: f32| (chars * per * s / (w - pads(l, s, w))).ceil().max(1.0) * tall * s;
        l.gap * s
            + match &l.body {
                Body::Text { level: 0, .. } => rows(0.52, 1.5),
                Body::Text { .. } => 2.2 * s,
                Body::Code { text, .. } => (text.matches('\n').count() + 1) as f32 * s * 1.35,
                Body::Row { .. } => rows(0.6, 1.5) + s,
                Body::Rule => 1.0,
                Body::Image { .. } => 12.0 * s,
            }
    }

    /// Acerta folha e deslocamento depois de somar pontos a `off`.
    fn settle(&mut self, p: &Painter, ink: &Ink, w: f32) {
        let n = self.page.leaves.len();
        self.top = self.top.min(n.saturating_sub(1));
        while self.off < 0.0 && self.top > 0 {
            self.top -= 1;
            self.off += self.measure(p, self.top, ink, w);
        }
        self.off = self.off.max(0.0);
        while self.top < n {
            let h = self.measure(p, self.top, ink, w);
            if self.off < h || self.top + 1 == n {
                break;
            }
            self.off -= h;
            self.top += 1;
        }
    }

    /// Último ponto até onde dá para rolar.
    fn limit(&mut self, p: &Painter, ink: &Ink, w: f32, room: f32) -> (usize, f32) {
        let mut left = room - ink.size * 3.0;
        for i in (0..self.page.leaves.len()).rev() {
            let h = self.measure(p, i, ink, w);
            if h >= left {
                return (i, h - left);
            }
            left -= h;
        }
        (0, 0.0)
    }

    /// Caractere sob o ponteiro.
    fn char_at(&self, m: Pos2) -> usize {
        let v = &self.page.leaves;
        let Some(first) = self.shown.first() else { return 0 };
        if m.y < first.1.y {
            return v[first.0].plain.start;
        }
        let s = self.shown.iter().rev().find(|s| m.y >= s.1.y).unwrap_or(first);
        let leaf = &v[s.0];
        let Some(l) = self.laid.get(&leaf.hash).filter(|_| !leaf.plain.is_empty()) else { return leaf.plain.start };
        let near = |p: &&Part| {
            let r = p.galley.rect.translate((s.1 + p.at).to_vec2());
            (m.x - m.x.clamp(r.left(), r.right())).abs()
        };
        let Some(p) = l.parts.iter().min_by(|a, b| near(a).total_cmp(&near(b))) else { return leaf.plain.start };
        (leaf.plain.start + p.start + p.galley.cursor_from_pos(m - (s.1 + p.at)).index).min(leaf.plain.end)
    }

    /// Endereço sob o ponteiro e os retângulos dele, para sublinhar.
    fn link_at(&self, m: Pos2) -> Option<(Arc<str>, Vec<Rect>)> {
        let (i, o, _) = *self.shown.iter().find(|s| m.y >= s.1.y && m.y < s.1.y + s.2)?;
        let leaf = &self.page.leaves[i];
        let l = self.laid.get(&leaf.hash)?;
        if let Body::Image { link, src, .. } = &leaf.body {
            let r = Rect::from_min_max(o + vec2(l.left, l.top), o + vec2(l.right, l.h));
            // sem figura (SVG, HEIC…), o clique abre no app de imagens
            let u = link.clone().or_else(|| (!l.parts.is_empty()).then(|| Arc::from(src.as_str())))?;
            return r.contains(m).then(|| (u, vec![]));
        }
        for (spans, p) in leaf.parts().iter().zip(&l.parts) {
            let mut n = 0;
            for s in *spans {
                let len = s.text.chars().count();
                if let Some(u) = &s.link {
                    let v: Vec<Rect> = rects(&p.galley, n..n + len).into_iter().map(|r| r.0.translate((o + p.at).to_vec2())).collect();
                    if v.iter().any(|r| r.contains(m)) {
                        return Some((u.clone(), v));
                    }
                }
                n += len;
            }
        }
        None
    }

    fn word(&self, c: usize) -> Range<usize> {
        let t = &self.page.plain;
        let is = |i: usize| t.get_char(i).is_some_and(|c| c.is_alphanumeric() || c == '_');
        let (mut a, mut b) = (c, c);
        while a > 0 && is(a - 1) {
            a -= 1;
        }
        while is(b) {
            b += 1;
        }
        if a == b { c..(c + 1).min(t.len_chars()) } else { a..b }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ui: &mut Ui, dir: Option<&Path>, hits: &[Range<usize>], colors: [Color32; 4], ink: &Ink, active: bool, main: bool) -> Reply {
        let [sel_color, hit_color, thumb, muted] = colors;
        let mut reply = Reply::default();
        let ctx = ui.ctx().clone();
        let (rect, resp) = ui.allocate_exact_size(ui.available_size().max(vec2(40.0, 40.0)), Sense::click_and_drag());
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        if self.page.leaves.is_empty() {
            if self.ready() {
                p.text(rect.center(), Align2::CENTER_CENTER, "Nada para ler ainda.", font(14.0), muted);
            }
            return reply;
        }
        self.frame += 1;
        if self.dir.as_deref() != dir {
            self.dir = dir.map(Path::to_path_buf);
            self.pics.clear();
        }
        let area = rect.shrink2(vec2(BAR + 6.0, 0.0));
        let w = area.width().min(ink.size * COLUMN).floor();
        let x = (area.center().x - w / 2.0).round();
        let key = (ink.clone(), w, crate::fonts::epoch());
        if self.key.as_ref() != Some(&key) {
            let frac = self.off / self.page.leaves.get(self.top).and_then(|l| self.known.get(&l.hash)).copied().unwrap_or(1.0).max(1.0);
            self.laid.clear();
            self.known.clear();
            self.key = Some(key);
            if self.top < self.page.leaves.len() {
                self.off = frac * self.measure(&p, self.top, ink, w);
            }
        }

        // ---- foco e teclado
        if !active {
            resp.surrender_focus();
        } else if resp.is_pointer_button_down_on() || main && ctx.memory(|m| m.focused().is_none()) {
            resp.request_focus();
        }
        let room = rect.height();
        if resp.has_focus() {
            let filter = EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: true, escape: false };
            ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
            let step = ink.size * 3.0;
            for e in ctx.input(|i| i.filtered_events(&filter)) {
                match e {
                    Event::Copy | Event::Cut if !self.sel.is_empty() => {
                        ctx.copy_text(self.selected());
                    }
                    Event::Key { key: Key::A, pressed: true, modifiers, .. } if modifiers.command => self.select_all(),
                    Event::Key { key, pressed: true, modifiers, .. } => {
                        match key {
                            Key::ArrowDown => self.off += step,
                            Key::ArrowUp => self.off -= step,
                            Key::PageDown => self.off += room * 0.9,
                            Key::PageUp => self.off -= room * 0.9,
                            Key::Space => self.off += room * if modifiers.shift { -0.9 } else { 0.9 },
                            Key::Home => (self.top, self.off) = (0, 0.0),
                            Key::End => self.want = Some(Goal::End),
                            Key::Escape => self.sel = 0..0,
                            _ => continue,
                        }
                        reply.touched = true;
                    }
                    _ => {}
                }
            }
        }

        // ---- rolagem
        if resp.contains_pointer() {
            let (d, zoom) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            reply.zoom = if zoom == 1.0 { 0.0 } else { zoom };
            self.off -= d;
            reply.touched |= d != 0.0;
        }
        let max = self.limit(&p, ink, w, room);
        match self.want.take() {
            None => {}
            Some(Goal::End) => (self.top, self.off) = max,
            Some(Goal::Leaf(i)) => {
                self.top = i.min(self.page.leaves.len() - 1);
                // o título encosta no alto, sem o espaço que o separa do anterior
                self.measure(&p, self.top, ink, w);
                self.off = (self.page.leaves[self.top].gap * ink.size - ink.size * 0.6).max(0.0);
            }
            Some(Goal::Line(l)) => {
                let v = self.page.leaves.clone_lines();
                let i = v.partition_point(|n| *n as f64 <= l).saturating_sub(1);
                let next = v[i..].iter().find(|n| **n > v[i]).copied().unwrap_or(v[i] + 1);
                self.top = i;
                self.off = (((l - v[i] as f64) / (next - v[i]) as f64).clamp(0.0, 1.0) as f32) * self.measure(&p, i, ink, w);
            }
            Some(Goal::Char(c)) => {
                let i = self.page.leaves.partition_point(|l| l.plain.start <= c).saturating_sub(1);
                self.measure(&p, i, ink, w);
                let leaf = &self.page.leaves[i];
                let y = self.laid.get(&leaf.hash).map_or(0.0, |l| {
                    let q = l.parts.iter().rev().find(|q| leaf.plain.start + q.start <= c).or(l.parts.first());
                    q.map_or(0.0, |q| q.at.y + q.galley.pos_from_cursor(CCursor::new(c - leaf.plain.start - q.start)).center().y)
                });
                let seen = self.shown.iter().any(|s| s.0 == i && (rect.top() + 20.0..rect.bottom() - 30.0).contains(&(s.1.y + y)));
                if !seen {
                    (self.top, self.off) = (i, y - room * 0.33);
                }
            }
        }
        self.settle(&p, ink, w);
        let max = self.limit(&p, ink, w, room);
        if (self.top, self.off) > max {
            (self.top, self.off) = max;
        }

        // barra: alturas medidas ou estimadas
        let (mut at, mut total, mut last) = (0.0f64, 0.0f64, 0.0f64);
        for (i, l) in self.page.leaves.iter().enumerate() {
            if i == self.top {
                at = total + self.off as f64;
            }
            if i == max.0 {
                last = total + max.1 as f64;
            }
            total += self.guess(l, ink, w) as f64;
        }
        if let Some(v) = bar(ui, &mut self.grab, true, rect, at, last, room as f64, 0.0, (muted, thumb)) {
            reply.touched = true;
            let mut left = v;
            for i in 0..self.page.leaves.len() {
                let h = self.guess(&self.page.leaves[i], ink, w) as f64;
                if left < h || i + 1 == self.page.leaves.len() {
                    // a estimada pode diferir da medida: guarda a proporção
                    (self.top, self.off) = (i, (left / h.max(1.0)) as f32 * self.measure(&p, i, ink, w));
                    break;
                }
                left -= h;
            }
            if v >= last || (self.top, self.off) > max {
                (self.top, self.off) = max;
            }
        }
        self.end = (self.top, self.off) >= max && max != (0, 0.0);

        // ---- folhas visíveis
        self.shown.clear();
        let mut y = rect.top() - self.off;
        let mut i = self.top;
        while y < rect.bottom() && i < self.page.leaves.len() {
            let h = self.measure(&p, i, ink, w);
            self.shown.push((i, pos2(x, y.round()), h));
            y += h;
            i += 1;
        }

        // ---- mouse
        let (pressed, held, shift, pointer) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.shift, i.pointer.interact_pos()));
        let mut under = None;
        let mut copy = None;
        if let Some(m) = pointer.filter(|m| resp.contains_pointer() && m.x < rect.right() - BAR) {
            let box_ = self.shown.iter().find_map(|(i, o, _)| {
                let leaf = &self.page.leaves[*i];
                let Some(Marker::Task(on, at)) = leaf.marker else { return None };
                let l = self.laid.get(&leaf.hash)?;
                task_box(o.x + l.left, o.y + l.middle(ink.size), ink.size).expand(3.0).contains(m).then_some((at, !on))
            });
            // botão de copiar no canto do bloco de código
            copy = self.shown.iter().find_map(|(i, o, h)| {
                let leaf = &self.page.leaves[*i];
                let Body::Code { whole, first: true, .. } = &leaf.body else { return None };
                let l = self.laid.get(&leaf.hash)?;
                let r = Rect::from_min_max(*o + vec2(l.left, l.top), *o + vec2(l.right, *h));
                r.contains(m).then(|| (Rect::from_min_size(pos2(r.right() - 36.0, r.top() + 5.0), Vec2::splat(30.0)), whole.clone()))
            });
            let on_copy = copy.as_ref().is_some_and(|c| c.0.contains(m));
            let still = self.down.is_some_and(|d| d.distance(m) <= 4.0);
            if self.drag.is_none() || still && self.sel.is_empty() {
                under = if on_copy || box_.is_some() { None } else { self.link_at(m) };
            }
            ctx.set_cursor_icon(if under.is_some() || on_copy || box_.is_some() { CursorIcon::PointingHand } else { CursorIcon::Text });
            if pressed {
                self.down = Some(m);
                reply.touched = true;
                let c = self.char_at(m);
                self.drag = if on_copy || box_.is_some() {
                    None
                } else if shift && !self.sel.is_empty() {
                    Some(self.sel.start..self.sel.start)
                } else {
                    Some(c..c)
                };
            }
            if resp.double_clicked() {
                self.sel = self.word(self.char_at(m));
            } else if resp.triple_clicked() {
                let c = self.char_at(m);
                let i = self.page.leaves.partition_point(|l| l.plain.start <= c).saturating_sub(1);
                self.sel = self.page.leaves[i].plain.clone();
            } else if resp.clicked() {
                if on_copy {
                    ctx.copy_text(copy.as_ref().map(|c| c.1.to_string()).unwrap_or_default());
                    reply.copied = true;
                } else if box_.is_some() {
                    reply.task = box_;
                } else if let Some(u) = &under {
                    reply.link = Some(u.0.clone());
                } else if !shift {
                    self.sel = 0..0;
                }
            }
        }
        if !held {
            self.drag = None;
        }
        if let (Some(m), Some(a)) = (pointer, self.drag.clone()) {
            if shift || self.down.is_some_and(|d| d.distance(m) > 4.0) {
                let c = self.char_at(m);
                self.sel = a.start.min(c)..a.end.max(c);
                let out = if m.y < rect.top() { m.y - rect.top() } else { (m.y - rect.bottom()).max(0.0) };
                if out != 0.0 {
                    self.off += (out * 0.3).clamp(-30.0, 30.0);
                    ctx.request_repaint();
                }
            }
        }

        // ---- desenho
        let page = self.page.clone();
        let first = page.leaves[self.top].plain.start;
        let seen = page.plain.char_to_byte(first);
        let mut n = hits.partition_point(|h| h.end <= seen);
        for (i, o, _) in &self.shown {
            let leaf = &page.leaves[*i];
            let Some(l) = self.laid.get(&leaf.hash) else { continue };
            let tex = if let Body::Image { src, .. } = &leaf.body { self.pics.get(src).and_then(|p| if let Pic::Ready(t, _) = &p.0 { Some(t) } else { None }) } else { None };
            // marcas por baixo das letras, mas por cima do fundo do código
            let place = p.add(egui::Shape::Noop);
            draw(&p, leaf, i.checked_sub(1).map(|i| &page.leaves[i]), l, ink, *o, tex);
            let mut marks = vec![];
            let mut mark = |r: Range<usize>, c: Color32| {
                let (a, b) = (r.start.max(leaf.plain.start), r.end.min(leaf.plain.end));
                if a >= b {
                    return;
                }
                let (a, b) = (a - leaf.plain.start, b - leaf.plain.start);
                for q in &l.parts {
                    if b > q.start {
                        for (r, _) in rects(&q.galley, a.saturating_sub(q.start)..b - q.start) {
                            marks.push(egui::Shape::rect_filled(r.translate((*o + q.at).to_vec2()), 2.0, c));
                        }
                    }
                }
            };
            while let Some(h) = hits.get(n) {
                if h.end > page.plain.len_bytes() {
                    break;
                }
                let r = page.plain.byte_to_char(h.start)..page.plain.byte_to_char(h.end);
                if r.start >= leaf.plain.end {
                    break;
                }
                let more = r.end > leaf.plain.end;
                mark(r, hit_color);
                if more {
                    break;
                }
                n += 1;
            }
            mark(self.sel.clone(), sel_color);
            if !marks.is_empty() {
                if matches!(leaf.body, Body::Code { .. } | Body::Row { head: true, .. }) {
                    // o fundo opaco cobriria a marca: ela vai por cima, translúcida
                    for m in marks {
                        if let egui::Shape::Rect(mut r) = m {
                            r.fill = r.fill.gamma_multiply(0.45);
                            p.add(r);
                        }
                    }
                } else {
                    p.set(place, egui::Shape::Vec(marks));
                }
            }
        }
        if let Some((u, v)) = &under {
            for r in v {
                p.hline(r.x_range(), r.bottom() - ink.size * 0.22, Stroke::new(1.0_f32, ink.link));
            }
            if resp.hovered() {
                resp.clone().on_hover_text_at_pointer(u.chars().take(200).collect::<String>());
            }
        }
        if let (Some((r, _)), false) = (&copy, self.drag.is_some()) {
            let hot = pointer.is_some_and(|m| r.contains(m));
            p.rect_filled(*r, CornerRadius::same(10), if hot { theme::mix(ink.code_bg, ink.link, 0.18) } else { ink.code_bg });
            p.text(r.center(), Align2::CENTER_CENTER, icons::COPY, font(16.0), if hot { ink.link } else { muted });
        }
        let (a, b) = (self.shown.first().map_or(0, |s| s.0), self.shown.last().map_or(0, |s| s.0));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, md::clean(&page.plain.slice(page.leaves[a].plain.start..page.leaves[b].plain.end).to_string())));

        // ---- limpeza
        if self.laid.len() > 1500 {
            let old = self.frame.saturating_sub(120);
            self.laid.retain(|_, l| l.used > old);
        }
        if self.pics.len() > PICTURES {
            let old = self.frame.saturating_sub(120);
            let laid = &mut self.laid;
            self.pics.retain(|k, v| {
                let keep = v.1 > old;
                if !keep {
                    laid.retain(|h, _| !page.leaves.iter().any(|l| l.hash == *h && matches!(&l.body, Body::Image { src, .. } if src == k)));
                }
                keep
            });
        }
        reply
    }
}

trait Lines {
    fn clone_lines(&self) -> Vec<usize>;
}
impl Lines for Vec<Leaf> {
    /// Linhas em ordem: notas e afins nunca fazem a posição voltar.
    fn clone_lines(&self) -> Vec<usize> {
        let mut m = 0;
        self.iter()
            .map(|l| {
                m = m.max(l.line);
                m
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rig {
        ctx: egui::Context,
        r: Reader,
        t: f64,
        ink: Ink,
        last: Reply,
        size: Vec2,
    }

    impl Rig {
        fn new(s: &str) -> Rig {
            let ctx = egui::Context::default();
            ctx.set_fonts(theme::font_definitions());
            let mut r = Rig { ctx, r: Reader::default(), t: 0.0, ink: Ink::paper(15.0), last: Reply::default(), size: vec2(600.0, 400.0) };
            r.r.set(md::parse(s), 1);
            r.run(vec![]);
            r.run(vec![]);
            r
        }
        fn run(&mut self, events: Vec<Event>) {
            self.t += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), time: Some(self.t), events, ..Default::default() };
            let (r, ink) = (&mut self.r, &self.ink);
            let mut last = Reply::default();
            let _ = self.ctx.clone().run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| last = r.show(ui, None, &[], [Color32::RED; 4], ink, true, true));
            });
            self.last = last;
        }
        fn press(&mut self, p: Pos2, pressed: bool) {
            self.run(vec![Event::PointerMoved(p), Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }
        fn click(&mut self, p: Pos2) -> Reply {
            self.t += 1.0;
            self.press(p, true);
            self.press(p, false);
            std::mem::take(&mut self.last)
        }
        fn drag(&mut self, a: Pos2, b: Pos2) {
            self.t += 1.0;
            self.press(a, true);
            self.run(vec![Event::PointerMoved(a.lerp(b, 0.5))]);
            self.run(vec![Event::PointerMoved(b)]);
            self.press(b, false);
        }
        fn key(&mut self, key: Key, modifiers: egui::Modifiers) {
            self.run(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        }
        fn spot(&self, text: &str) -> Pos2 {
            let g = &self.r.page;
            let s = g.plain.to_string();
            let c = s[..s.find(text).unwrap()].chars().count();
            for (i, o, _) in &self.r.shown {
                let leaf = &g.leaves[*i];
                if leaf.plain.contains(&c) {
                    let l = &self.r.laid[&leaf.hash];
                    let q = l.parts.iter().rev().find(|q| leaf.plain.start + q.start <= c).unwrap();
                    let r = rects(&q.galley, c - leaf.plain.start - q.start..c + 1 - leaf.plain.start - q.start)[0].0;
                    return r.translate((*o + q.at).to_vec2()).center();
                }
            }
            panic!("{text} não está na tela");
        }
    }

    fn long() -> String {
        (0..400).map(|i| if i % 9 == 0 { format!("## Título {i}\n\n") } else if i % 7 == 0 { format!("| a{i} | b |\n|--|--|\n| 1 | dois três |\n\n") } else { format!("Parágrafo {i} {}\n\n", "com palavras ".repeat(i % 40)) }).collect()
    }

    #[test]
    fn click_on_links_and_tasks() {
        let mut r = Rig::new("Um [link](a.md) aqui.\n\n- [ ] fazer\n- [x] feito\n\n|c|d|\n|-|-|\n|1|[cel](b.md)|\n");
        let p = r.spot("link");
        assert_eq!(r.click(p).link.as_deref(), Some("a.md"));
        let p = r.spot("cel");
        assert_eq!(r.click(p).link.as_deref(), Some("b.md"));
        let p = r.spot("aqui");
        assert!(r.click(p).link.is_none());
        let p = r.spot("fazer") - vec2(19.0, 0.0);
        assert_eq!(r.click(p).task, Some((25, true)));
        // arrastar a partir de um link seleciona, não abre
        let (a, b) = (r.spot("link"), r.spot("aqui"));
        r.drag(a, b);
        assert!(r.last.link.is_none() && r.r.selected().starts_with("ink"), "{}", r.r.selected());
    }

    #[test]
    fn selection_crosses_blocks_and_copies_plain_text() {
        let mut r = Rig::new("# Um\n\nlinha **dois** x\n\n- item\n\n```\ncod\n```\n");
        let (a, b) = (r.spot("dois") - vec2(4.0, 0.0), r.spot("cod") + vec2(40.0, 0.0));
        r.drag(a, b);
        assert_eq!(r.r.selected(), "dois x\n\nitem\n\ncod");
        // ao contrário dá no mesmo
        r.drag(b, a);
        assert_eq!(r.r.selected(), "dois x\n\nitem\n\ncod");
        let p = r.spot("linha");
        r.click(p);
        assert_eq!(r.r.selected(), "");
        r.key(Key::A, egui::Modifiers::COMMAND);
        assert_eq!(r.r.selected(), "Um\n\nlinha dois x\n\nitem\n\ncod");
    }

    #[test]
    fn scroll_bar_never_selects_or_opens() {
        let mut r = Rig::new(&long());
        for (a, b) in [(pos2(593.0, 8.0), pos2(593.0, 200.0)), (pos2(593.0, 380.0), pos2(300.0, 100.0)), (pos2(593.0, 250.0), pos2(200.0, 390.0))] {
            let at = r.r.line().0;
            r.drag(a, b);
            assert_ne!(r.r.line().0, at, "a barra rola");
            assert!(r.r.sel.is_empty() && r.last.link.is_none());
        }
        r.drag(pos2(593.0, 100.0), pos2(593.0, 900.0));
        assert!(r.r.line().1, "até o fim");
        r.drag(pos2(593.0, 390.0), pos2(593.0, -500.0));
        assert_eq!(r.r.line().0, 0.0);
    }

    #[test]
    fn position_survives_width_size_and_edits() {
        let s = long();
        let mut r = Rig::new(&s);
        for want in [0.0, 37.0, 200.5, 611.0] {
            r.r.go_line(want);
            r.run(vec![]);
            assert!((r.r.line().0 - want).abs() < 0.6, "{want} → {}", r.r.line().0);
            r.size.x = if r.size.x > 500.0 { 420.0 } else { 700.0 };
            r.run(vec![]);
            assert!((r.r.line().0 - want).abs() < 0.6);
            r.ink.size = 29.0 - r.ink.size;
            r.run(vec![]);
            assert!((r.r.line().0 - want).abs() < 0.6);
            r.r.set(md::parse(&s.replace("palavras", "letras")), 2);
            r.run(vec![]);
            assert!((r.r.line().0 - want).abs() < 0.6, "{want} → {}", r.r.line().0);
        }
        r.key(Key::End, Default::default());
        r.run(vec![]);
        assert!(r.r.line().1);
        let last = r.r.shown.last().unwrap().0;
        assert_eq!(last, r.r.page.leaves.len() - 1, "a última folha aparece inteira");
        r.key(Key::Home, Default::default());
        assert_eq!(r.r.line().0, 0.0);
    }

    #[test]
    fn keys_move_by_what_is_on_screen() {
        let mut r = Rig::new(&long());
        // descer página a página passa por todas as folhas, sem saltar nenhuma
        let mut seen = 0;
        for _ in 0..2000 {
            let (a, b) = (r.r.shown[0].0, r.r.shown.last().unwrap().0);
            assert!(a <= seen, "saltou da folha {seen} para a {a}");
            seen = b;
            if r.r.line().1 {
                break;
            }
            r.key(Key::PageDown, Default::default());
        }
        assert_eq!(seen, r.r.page.leaves.len() - 1);
        r.key(Key::PageUp, Default::default());
        assert!(!r.r.line().1);
    }

    #[test]
    fn found_text_comes_to_the_screen() {
        let s = format!("{}\n\nagulha no fim de um parágrafo {}agulha2\n\n{}", long(), "bem comprido ".repeat(300), long());
        let mut r = Rig::new(&s);
        let t = r.r.page.plain.to_string();
        for word in ["agulha2", "agulha no", "Título 9"] {
            let a = t[..t.find(word).unwrap()].chars().count();
            r.r.reveal(a..a + word.chars().count());
            r.run(vec![]);
            r.run(vec![]);
            assert!((0.0..400.0).contains(&r.spot(word).y), "{word}");
            assert_eq!(r.r.selected(), word);
        }
    }

    #[test]
    fn only_safe_local_paths() {
        let d = Some(Path::new("/base"));
        assert_eq!(local(d, "img/a%20b.png?x#y"), Some("/base/img/a b.png".into()));
        assert_eq!(local(d, "../a.md#s"), Some("/base/../a.md".into()));
        for bad in ["\\\\servidor\\x.png", "//servidor/x.png", "%5C%5Cservidor%5Cx.png", "/%2Fservidor/x", "http://a.com/x.png", "file:///etc/passwd", "file://servidor/x", "javascript:alert(1)", "data:image/png;base64,AA", "", "a\0b", "/etc/passwd", "\\\\?\\UNC\\servidor\\x", "a.txt:oculto"] {
            assert_eq!(local(d, bad), None, "{bad}");
        }
        assert_eq!(local(None, "a.png"), None);
    }

    #[test]
    fn columns_fit() {
        assert_eq!(columns(&[50.0, 60.0], 200.0), [50.0, 60.0]);
        assert_eq!(columns(&[50.0, 900.0, 300.0], 400.0), [50.0, 175.0, 175.0]);
    }
}
