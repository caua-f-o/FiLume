//! PDF de texto a partir de um [`Doc`]: páginas A4 com as fontes padrão do PDF
//! (Helvetica e Courier, que todo leitor tem; nada é embutido), quebra de
//! linha, títulos, listas, citações, código, tabelas com grade e links.
//!
//! As fontes padrão só cobrem o alfabeto latino (WinAnsi): português, espanhol,
//! francês etc. saem perfeitos; outros caracteres viram "?" e isso é avisado.

use super::base14::HELVETICA;
use super::doc::{Block, Doc, Span};
use std::fmt::Write as _;
use std::io::Write as _;

const PAGE_W: f32 = 595.28;
const PAGE_H: f32 = 841.89;
const MARGIN: f32 = 56.7;

/// Fonte: 0 Helvetica, 1 negrito, 2 itálico, 3 negrito itálico, 4 Courier.
#[derive(Clone, Copy, PartialEq)]
struct Font(u8);

impl Font {
    fn of(s: &Span, bold: bool) -> Font {
        if s.code {
            Font(4)
        } else {
            Font((s.bold || bold) as u8 + 2 * s.italic as u8)
        }
    }
    fn width(self, b: u8) -> f32 {
        if self.0 == 4 {
            600.0
        } else {
            HELVETICA[self.0 as usize][b as usize] as f32
        }
    }
}

/// Caractere → byte WinAnsi (`None` = não existe nas fontes padrão).
fn winansi(c: char) -> Option<u8> {
    let u = c as u32;
    if (0x20..0x7F).contains(&u) || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    const HI: [char; 32] = [
        '€', '\u{0}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{0}', 'Ž', '\u{0}', '\u{0}', '‘', '’', '“', '”', '•', '–', '—', '˜',
        '™', 'š', '›', 'œ', '\u{0}', 'ž', 'Ÿ',
    ];
    HI.iter().position(|&h| h == c && h != '\0').map(|i| 0x80 + i as u8)
}

/// Troca por equivalentes os caracteres comuns que não existem em WinAnsi.
fn fallback(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{2212}' | '\u{2010}' | '\u{2011}' => "-",
        '\u{2192}' => "->",
        '\u{2190}' => "<-",
        '\u{2194}' => "<->",
        '\u{21D2}' => "=>",
        '\u{2264}' => "<=",
        '\u{2265}' => ">=",
        '\u{2260}' => "!=",
        '\u{2248}' => "~",
        '\u{2713}' | '\u{2714}' | '\u{2611}' | '\u{2612}' => "[x]",
        '\u{2610}' => "[ ]",
        '\u{25E6}' | '\u{25AA}' | '\u{25CF}' => "•",
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => "",
        '\u{2002}' | '\u{2003}' | '\u{2009}' | '\u{202F}' => " ",
        _ => return None,
    })
}

/// Texto → bytes WinAnsi, contando o que virou "?".
fn encode(s: &str, missing: &mut usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c == '\t' {
            out.extend_from_slice(b"    ");
        } else if let Some(b) = winansi(c) {
            out.push(b);
        } else if let Some(f) = fallback(c) {
            out.extend(f.chars().filter_map(winansi));
        } else if !c.is_control() {
            out.push(b'?');
            *missing += 1;
        }
    }
    out
}

#[derive(Clone)]
struct Piece {
    font: Font,
    bytes: Vec<u8>,
    link: Option<String>,
    strike: bool,
}

#[derive(Clone, Default)]
struct Line {
    /// (x relativo ao começo da linha, trecho)
    items: Vec<(f32, Piece)>,
    width: f32,
}

fn measure(font: Font, b: &[u8], size: f32) -> f32 {
    b.iter().map(|&c| font.width(c)).sum::<f32>() * size / 1000.0
}

/// Quebra os trechos em linhas de no máximo `width` pontos.
fn wrap(spans: &[Span], width: f32, size: f32, bold: bool, missing: &mut usize) -> Vec<Line> {
    // palavras: (fonte, bytes, link, riscado, quebra forçada antes)
    let mut words: Vec<(Piece, bool)> = Vec::new();
    for s in spans {
        let font = Font::of(s, bold);
        for (k, line) in s.text.split('\n').enumerate() {
            let bytes = encode(line, missing);
            let mut start = 0;
            let mut first = true;
            // cada palavra leva os espaços que vêm depois dela
            let mut i = 0;
            while i <= bytes.len() {
                let at_end = i == bytes.len();
                if at_end || (bytes[i] == b' ' && (i + 1 == bytes.len() || bytes[i + 1] != b' ')) {
                    let end = if at_end { i } else { i + 1 };
                    if end > start || (first && k > 0) {
                        words.push((Piece { font, bytes: bytes[start..end].to_vec(), link: s.link.clone(), strike: s.strike }, first && k > 0));
                        first = false;
                    }
                    start = end;
                }
                i += 1;
            }
            if first && k > 0 {
                words.push((Piece { font, bytes: Vec::new(), link: None, strike: false }, true));
            }
        }
    }
    let mut lines = vec![Line::default()];
    for (w, forced) in words {
        if forced {
            lines.push(Line::default());
        }
        let ww = measure(w.font, &w.bytes, size);
        let trimmed = w.bytes.iter().rposition(|&b| b != b' ').map(|p| &w.bytes[..=p]).unwrap_or(&[]);
        let tw = measure(w.font, trimmed, size);
        let line = lines.last_mut().unwrap();
        if line.width + tw <= width || line.items.is_empty() && tw <= width {
            line.items.push((line.width, w));
            line.width += ww;
            continue;
        }
        if tw <= width {
            let mut l = Line::default();
            l.items.push((0.0, w));
            l.width = ww;
            lines.push(l);
            continue;
        }
        // palavra maior que a linha: quebra por caractere
        let mut cur = Vec::new();
        let mut cw = lines.last().unwrap().width;
        for &b in &w.bytes {
            let bw = w.font.width(b) * size / 1000.0;
            if cw + bw > width && (!cur.is_empty() || cw > 0.0) {
                let line = lines.last_mut().unwrap();
                let x = line.width;
                line.items.push((x, Piece { bytes: std::mem::take(&mut cur), ..w.clone() }));
                line.width = cw;
                lines.push(Line::default());
                cw = 0.0;
            }
            cur.push(b);
            cw += bw;
        }
        let line = lines.last_mut().unwrap();
        let x = line.width;
        line.items.push((x, Piece { bytes: cur, ..w.clone() }));
        line.width = cw;
    }
    lines
}

fn pdf_str(b: &[u8], out: &mut Vec<u8>) {
    out.push(b'(');
    for &c in b {
        match c {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(c);
            }
            b'\r' => out.extend_from_slice(b"\\r"),
            _ => out.push(c),
        }
    }
    out.push(b')');
}

struct Page {
    content: Vec<u8>,
    links: Vec<([f32; 4], String)>,
    /// Imagens usadas, por índice em `Writer::pics`.
    pics: Vec<usize>,
}

struct Writer {
    pages: Vec<Page>,
    y: f32,
    missing: usize,
    landscape: bool,
    pics: Vec<Vec<u8>>,
}

impl Writer {
    fn w(&self) -> f32 {
        if self.landscape {
            PAGE_H
        } else {
            PAGE_W
        }
    }
    fn h(&self) -> f32 {
        if self.landscape {
            PAGE_W
        } else {
            PAGE_H
        }
    }
    fn avail(&self) -> f32 {
        self.w() - 2.0 * MARGIN
    }
    fn new_page(&mut self) {
        self.pages.push(Page { content: Vec::new(), links: Vec::new(), pics: Vec::new() });
        self.y = self.h() - MARGIN;
    }
    fn at_top(&self) -> bool {
        (self.y - (self.h() - MARGIN)).abs() < 0.5
    }
    /// Garante `h` pontos livres na página (senão começa outra).
    fn ensure(&mut self, h: f32) {
        if self.pages.is_empty() || (self.y - h < MARGIN && !self.at_top()) {
            self.new_page();
        }
    }
    fn page(&mut self) -> &mut Page {
        self.pages.last_mut().unwrap()
    }
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, gray: f32) {
        let c = &mut self.page().content;
        let _ = write!(c, "q {gray:.3} g {x:.2} {y:.2} {w:.2} {h:.2} re f Q\n");
    }
    fn hline(&mut self, x0: f32, x1: f32, y: f32, gray: f32, width: f32) {
        let c = &mut self.page().content;
        let _ = write!(c, "q {gray:.3} G {width:.2} w {x0:.2} {y:.2} m {x1:.2} {y:.2} l S Q\n");
    }
    fn vline(&mut self, x: f32, y0: f32, y1: f32, gray: f32, width: f32) {
        let c = &mut self.page().content;
        let _ = write!(c, "q {gray:.3} G {width:.2} w {x:.2} {y0:.2} m {x:.2} {y1:.2} l S Q\n");
    }
    /// Escreve uma linha com a linha de base em `base`.
    fn line(&mut self, l: &Line, x: f32, base: f32, size: f32, gray: f32) {
        for (dx, p) in &l.items {
            if p.bytes.is_empty() {
                continue;
            }
            let x = x + dx;
            let link = p.link.is_some();
            let tw = measure(p.font, &p.bytes, size);
            let c = &mut self.pages.last_mut().unwrap().content;
            if link {
                let _ = write!(c, "BT 0.020 0.388 0.757 rg /F{} {size:.2} Tf {x:.2} {base:.2} Td ", p.font.0 + 1);
            } else {
                let _ = write!(c, "BT {gray:.3} g /F{} {size:.2} Tf {x:.2} {base:.2} Td ", p.font.0 + 1);
            }
            pdf_str(&p.bytes, c);
            c.extend_from_slice(b" Tj ET\n");
            let vis = measure(p.font, p.bytes.strip_suffix(b" ").unwrap_or(&p.bytes), size);
            if link {
                self.hline(x, x + vis, base - size * 0.12, 0.0, size * 0.05);
                let url = p.link.clone().unwrap();
                self.page().links.push(([x, base - size * 0.25, x + tw, base + size * 0.85], url));
            }
            if p.strike {
                self.hline(x, x + vis, base + size * 0.3, gray, size * 0.06);
            }
        }
    }
    /// Parágrafo com quebra de linha e mudança de página.
    fn para(&mut self, spans: &[Span], x: f32, width: f32, size: f32, bold: bool, gray: f32, lead: f32) -> (usize, f32) {
        let lines = wrap(spans, width, size, bold, &mut self.missing);
        let lh = size * lead;
        for l in &lines {
            self.ensure(lh);
            let base = self.y - size * 0.95;
            self.line(l, x, base, size, gray);
            self.y -= lh;
        }
        (lines.len(), lh)
    }
}

/// Larguras das colunas: natural se couber; senão, divide o espaço.
fn column_widths(rows: &[Vec<Vec<Span>>], ncol: usize, avail: f32, size: f32, pad: f32) -> Vec<f32> {
    let mut nat = vec![0f32; ncol];
    let mut min = vec![0f32; ncol];
    let mut dummy = 0;
    for (ri, r) in rows.iter().enumerate() {
        for (c, cell) in r.iter().enumerate().take(ncol) {
            for s in cell {
                let f = Font::of(s, ri == 0);
                for line in s.text.split('\n') {
                    let b = encode(line, &mut dummy);
                    nat[c] = nat[c].max(measure(f, &b, size) + 2.0 * pad);
                    for w in b.split(|&x| x == b' ') {
                        min[c] = min[c].max((measure(f, w, size) + 2.0 * pad).min(avail / 3.0));
                    }
                }
            }
        }
    }
    for c in 0..ncol {
        // folga contra arredondamento (senão a palavra mais longa quebra)
        nat[c] = nat[c].max(min[c]).max(2.0 * pad + size) + 1.0;
        min[c] = min[c].max(2.0 * pad + size);
    }
    let total: f32 = nat.iter().sum();
    if total <= avail {
        return nat;
    }
    let tmin: f32 = min.iter().sum();
    if tmin >= avail {
        return min.iter().map(|m| m * avail / tmin).collect();
    }
    let extra = avail - tmin;
    let want: f32 = nat.iter().zip(&min).map(|(n, m)| n - m).sum();
    nat.iter().zip(&min).map(|(n, m)| m + (n - m) * extra / want.max(1e-3)).collect()
}

fn table(wr: &mut Writer, rows: &[Vec<Vec<Span>>], header: bool, size: f32) {
    let ncol = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if ncol == 0 {
        return;
    }
    let pad = size * 0.4;
    let widths = column_widths(rows, ncol, wr.avail(), size, pad);
    let lead = 1.25;
    let empty: Vec<Span> = Vec::new();
    let layout = |wr: &mut Writer, r: &Vec<Vec<Span>>, bold: bool| -> (Vec<Vec<Line>>, f32) {
        let cells: Vec<Vec<Line>> = (0..ncol).map(|c| wrap(r.get(c).unwrap_or(&empty), widths[c] - 2.0 * pad, size, bold, &mut wr.missing)).collect();
        let n = cells.iter().map(|l| l.len()).max().unwrap_or(1).max(1);
        (cells, n as f32 * size * lead + 2.0 * pad)
    };
    let draw = |wr: &mut Writer, cells: &[Vec<Line>], h: f32, head: bool| {
        let top = wr.y;
        let x0 = MARGIN;
        let total: f32 = widths.iter().sum();
        if head {
            wr.rect(x0, top - h, total, h, 0.93);
        }
        let mut x = x0;
        for (c, lines) in cells.iter().enumerate() {
            let mut base = top - pad - size * 0.95;
            for l in lines {
                wr.line(l, x + pad, base, size, 0.1);
                base -= size * lead;
            }
            x += widths[c];
        }
        // grade
        wr.hline(x0, x0 + total, top, 0.6, 0.5);
        wr.hline(x0, x0 + total, top - h, 0.6, 0.5);
        let mut x = x0;
        wr.vline(x, top, top - h, 0.6, 0.5);
        for w in &widths {
            x += w;
            wr.vline(x, top, top - h, 0.6, 0.5);
        }
        wr.y -= h;
    };
    let head = if header && !rows.is_empty() { Some(layout(wr, &rows[0], true)) } else { None };
    let page_room = wr.h() - 2.0 * MARGIN;
    for (i, r) in rows.iter().enumerate() {
        let is_head = header && i == 0;
        let (cells, h) = if is_head { head.clone().unwrap() } else { layout(wr, r, false) };
        let need = h.min(page_room);
        if wr.pages.is_empty() || wr.y - need < MARGIN {
            wr.new_page();
            // repete o cabeçalho no alto da página nova
            if let (Some((hc, hh)), false) = (&head, is_head) {
                draw(wr, hc, *hh, true);
            }
        }
        if h > page_room {
            // célula enorme: corta no fim da página (raro; avisado pelo chamador)
            let keep = ((page_room - 2.0 * pad) / (size * lead)).floor().max(1.0) as usize;
            let cut: Vec<Vec<Line>> = cells.iter().map(|l| l.iter().take(keep).cloned().collect()).collect();
            draw(wr, &cut, page_room, is_head);
        } else {
            draw(wr, &cells, h, is_head);
        }
    }
    wr.y -= size * 0.8;
}

/// Opções de página do PDF.
#[derive(Clone, Copy, Default)]
pub struct PdfLayout {
    /// Página deitada (tabelas largas).
    pub landscape: bool,
    /// Tamanho do texto das tabelas (0 = 9,5 pt).
    pub table_size: f32,
}

/// Monta o PDF. Devolve os bytes, o número de páginas e quantos caracteres
/// viraram "?".
pub fn render(doc: &Doc, layout: PdfLayout) -> crate::Result<(Vec<u8>, usize, usize)> {
    let mut wr = Writer { pages: Vec::new(), y: 0.0, missing: 0, landscape: layout.landscape, pics: Vec::new() };
    wr.new_page();
    let body = 11.0;
    let mut prev_item = false;
    for b in &doc.blocks {
        let avail = wr.avail();
        if prev_item && !matches!(b, Block::Item { .. }) {
            wr.y -= body * 0.5;
        }
        prev_item = matches!(b, Block::Item { .. });
        match b {
            Block::Heading(l, s) => {
                let size = [20.0, 16.0, 13.5, 12.0, 11.0, 11.0][(*l as usize).clamp(1, 6) - 1];
                if !wr.at_top() {
                    wr.y -= size * 0.6;
                }
                // título não fica sozinho no pé da página
                wr.ensure(size * 1.3 + body * 3.0);
                wr.para(s, MARGIN, avail, size, true, 0.12, 1.25);
                wr.y -= size * 0.35;
            }
            Block::Para(s) => {
                wr.para(s, MARGIN, avail, body, false, 0.1, 1.4);
                wr.y -= body * 0.6;
            }
            Block::Item { ordered, number, depth, task, spans, .. } => {
                let indent = 18.0 * (*depth as f32 + 1.0);
                let marker = if *ordered { format!("{number}.") } else { "•".into() };
                let mut spans = spans.clone();
                if let Some(t) = task {
                    spans.insert(0, Span::plain(if *t { "[x] " } else { "[ ] " }));
                }
                let mb = encode(&marker, &mut wr.missing);
                wr.ensure(body * 1.4);
                let base = wr.y - body * 0.95;
                let mw = measure(Font(0), &mb, body);
                let line = Line { items: vec![(0.0, Piece { font: Font(0), bytes: mb, link: None, strike: false })], width: mw };
                wr.line(&line, MARGIN + indent - 5.0 - mw, base, body, 0.1);
                wr.para(&spans, MARGIN + indent, avail - indent, body, false, 0.1, 1.4);
                wr.y -= body * 0.15;
            }
            Block::Quote(s) => {
                let top_page = wr.pages.len();
                let top = wr.y;
                let mut it = s.clone();
                for x in &mut it {
                    x.italic = true;
                }
                wr.para(&it, MARGIN + 16.0, avail - 16.0, body, false, 0.35, 1.4);
                if wr.pages.len() == top_page {
                    wr.vline(MARGIN + 4.0, top, wr.y + body * 0.2, 0.75, 2.5);
                }
                wr.y -= body * 0.6;
            }
            Block::Code(c) => {
                let size = 9.0;
                let lh = size * 1.3;
                let spans = vec![Span { text: c.clone(), code: true, ..Default::default() }];
                let lines = wrap(&spans, avail - 12.0, size, false, &mut wr.missing);
                wr.y -= 2.0;
                for l in &lines {
                    wr.ensure(lh);
                    wr.rect(MARGIN, wr.y - lh, avail, lh, 0.95);
                    let base = wr.y - size * 0.95 - 1.0;
                    wr.line(l, MARGIN + 6.0, base, size, 0.1);
                    wr.y -= lh;
                }
                wr.y -= body * 0.8;
            }
            Block::Table { rows, header } => {
                let size = if layout.table_size > 0.0 { layout.table_size } else { 9.5 };
                table(&mut wr, rows, *header, size);
            }
            Block::Image(p) => {
                let room = (wr.h() - 2.0 * MARGIN) * 0.9;
                let (w, h) = p.fit(avail, room);
                let Some(o) = image_object(p) else {
                    wr.para(&[Span { italic: true, ..Span::plain(&format!("[imagem: {}]", p.alt)) }], MARGIN, avail, body, false, 0.1, 1.4);
                    continue;
                };
                let n = wr.pics.iter().position(|x| *x == o).unwrap_or_else(|| {
                    wr.pics.push(o);
                    wr.pics.len() - 1
                });
                wr.ensure(h);
                let y = wr.y - h;
                let g = wr.page();
                let _ = write!(g.content, "q {w:.2} 0 0 {h:.2} {MARGIN:.2} {y:.2} cm /I{n} Do Q\n");
                if !g.pics.contains(&n) {
                    g.pics.push(n);
                }
                wr.y -= h + body * 0.8;
            }
            Block::Rule => {
                wr.ensure(body);
                wr.y -= body * 0.4;
                wr.hline(MARGIN, MARGIN + avail, wr.y, 0.65, 0.7);
                wr.y -= body * 0.8;
            }
            Block::PageBreak => {
                if !wr.at_top() {
                    wr.new_page();
                }
            }
        }
    }
    let pages = wr.pages.len();
    Ok((assemble(&wr, &doc.title), pages, wr.missing))
}

/// Imagem como objeto do PDF: JPEG entra como está; PNG, com a transparência
/// sobre branco.
fn image_object(p: &super::doc::Picture) -> Option<Vec<u8>> {
    let (w, h) = (p.w, p.h);
    let color = p.jpeg.then(|| image::ImageReader::with_format(std::io::Cursor::new(&p.data), image::ImageFormat::Jpeg).into_decoder().ok().map(|d| image::ImageDecoder::color_type(&d))).flatten();
    let (space, filter, data) = match color {
        Some(image::ColorType::Rgb8) => ("DeviceRGB", "DCTDecode", p.data.clone()),
        Some(image::ColorType::L8) => ("DeviceGray", "DCTDecode", p.data.clone()),
        _ => {
            let i = image::load_from_memory(&p.data).ok()?.into_rgba8();
            let rgb: Vec<u8> = i.pixels().flat_map(|q| [0, 1, 2].map(|c| ((q[c] as u32 * q[3] as u32 + 255 * (255 - q[3] as u32) + 127) / 255) as u8)).collect();
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(&rgb).ok()?;
            ("DeviceRGB", "FlateDecode", z.finish().ok()?)
        }
    };
    let mut o = format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /{space} /BitsPerComponent 8 /Filter /{filter} /Length {} >>\nstream\n", data.len()).into_bytes();
    o.extend_from_slice(&data);
    o.extend_from_slice(b"\nendstream");
    Some(o)
}

fn utf16_hex(s: &str) -> String {
    let mut o = String::from("<FEFF");
    for u in s.encode_utf16() {
        let _ = write!(o, "{u:04X}");
    }
    o.push('>');
    o
}

fn assemble(wr: &Writer, title: &str) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();
    let n = wr.pages.len();
    // 1 catálogo · 2 páginas · 3 info · 4..8 fontes · depois página e conteúdo
    let font_names = ["Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique", "Courier"];
    let page_obj = |i: usize| 9 + 2 * i;
    let mut obj = |out: &mut Vec<u8>, body: &[u8]| {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n", offsets.len());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", page_obj(i))).collect();
    obj(&mut out, format!("<< /Type /Pages /Count {n} /Kids [{}] >>", kids.join(" ")).as_bytes());
    obj(&mut out, format!("<< /Producer (FiLume) /Title {} >>", utf16_hex(title)).as_bytes());
    for f in font_names {
        obj(&mut out, format!("<< /Type /Font /Subtype /Type1 /BaseFont /{f} /Encoding /WinAnsiEncoding >>").as_bytes());
    }
    let (w, h) = (wr.w(), wr.h());
    for (i, p) in wr.pages.iter().enumerate() {
        let mut annots = String::new();
        for (r, url) in &p.links {
            let mut u = Vec::new();
            pdf_str(url.as_bytes(), &mut u);
            let _ = write!(
                annots,
                "<< /Type /Annot /Subtype /Link /Rect [{:.2} {:.2} {:.2} {:.2}] /Border [0 0 0] /A << /S /URI /URI {} >> >> ",
                r[0],
                r[1],
                r[2],
                r[3],
                String::from_utf8_lossy(&u)
            );
        }
        let pics: String = p.pics.iter().map(|k| format!("/I{k} {} 0 R ", 9 + 2 * n + k)).collect();
        let pics = if pics.is_empty() { pics } else { format!(" /XObject << {pics}>>") };
        let annots = if annots.is_empty() { String::new() } else { format!(" /Annots [{annots}]") };
        obj(
            &mut out,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] /Resources << /Font << /F1 4 0 R /F2 5 0 R /F3 6 0 R /F4 7 0 R /F5 8 0 R >>{pics} >> /Contents {} 0 R{annots} >>",
                page_obj(i) + 1
            )
            .as_bytes(),
        );
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = z.write_all(&p.content);
        let data = z.finish().unwrap_or_default();
        let mut body = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(&data);
        body.extend_from_slice(b"\nendstream");
        obj(&mut out, &body);
    }
    for p in &wr.pics {
        obj(&mut out, p);
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for o in &offsets {
        let _ = write!(out, "{o:010} 00000 n \n");
    }
    let _ = write!(out, "trailer\n<< /Size {} /Root 1 0 R /Info 3 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding() {
        let mut m = 0;
        assert_eq!(encode("Ação “ok” – 5€", &mut m), b"A\xe7\xe3o \x93ok\x94 \x96 5\x80");
        assert_eq!(m, 0);
        assert_eq!(encode("日本 → x", &mut m), b"?? -> x");
        assert_eq!(m, 2);
    }

    #[test]
    fn wraps_and_breaks_long_words() {
        let mut m = 0;
        let s = vec![Span::plain(&"palavra ".repeat(40))];
        let lines = wrap(&s, 200.0, 11.0, false, &mut m);
        assert!(lines.len() > 5);
        assert!(lines.iter().all(|l| l.width <= 200.0 + 11.0 * 0.3));
        let long = vec![Span::plain(&"x".repeat(300))];
        let lines = wrap(&long, 100.0, 11.0, false, &mut m);
        assert!(lines.len() >= 5 && lines.iter().all(|l| l.width <= 100.01));
        let br = vec![Span::plain("a\n\nb")];
        assert_eq!(wrap(&br, 100.0, 11.0, false, &mut m).len(), 3);
    }
}
