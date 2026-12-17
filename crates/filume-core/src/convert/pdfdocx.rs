//! PDF → Word (DOCX) editável.
//!
//! Parte da análise do editor ([`crate::edit`]): parágrafos com fonte, tamanho,
//! estilo, cor, alinhamento, recuos e linhas; tabelas pela grade; links; e os
//! objetos gráficos da página. Daí:
//!
//! - cabeçalhos e rodapés repetidos viram cabeçalho/rodapé do Word (o número
//!   da página vira o campo PÁGINA);
//! - a página é dividida em faixas e colunas (corte XY): texto corrido vira
//!   parágrafos; colunas lado a lado viram uma tabela de leiaute sem bordas, e
//!   linhas alinhadas em colunas (faturas, formulários) viram uma tabela;
//! - o espaçamento vertical reproduz o do PDF (entrelinha exata medida e
//!   espaço antes de cada parágrafo), então cada página cai no mesmo lugar;
//! - listas viram listas do Word (marcadores e números de verdade), títulos
//!   ganham os estilos Título 1–4 (painel de navegação);
//! - tabelas mantêm larguras, alturas, células mescladas, bordas e cores de
//!   fundo (lidas da própria página);
//! - imagens entram com os bytes originais (JPEG sem recompressão); desenhos
//!   viram imagem; o que fica atrás do texto vai como objeto flutuante.

use super::doc::{check_package, xml_escape, zip_files};
use crate::edit::{Align, Annot, Block, Run, Session};
use crate::{extract, Image, ImageFormat, PdfDoc, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

// ------------------------------------------------------------------ geometria

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Rect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Rect {
    fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect { x0: x0.min(x1), y0: y0.min(y1), x1: x0.max(x1), y1: y0.max(y1) }
    }
    fn from_norm(n: [f32; 4], w: f32, h: f32) -> Rect {
        Rect::new(n[0] * w, n[1] * h, n[2] * w, n[3] * h)
    }
    fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    fn area(&self) -> f32 {
        self.w().max(0.0) * self.h().max(0.0)
    }
    fn union(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    fn grow(&self, d: f32) -> Rect {
        Rect { x0: self.x0 - d, y0: self.y0 - d, x1: self.x1 + d, y1: self.y1 + d }
    }
    fn inter(&self, o: &Rect) -> f32 {
        let w = self.x1.min(o.x1) - self.x0.max(o.x0);
        let h = self.y1.min(o.y1) - self.y0.max(o.y0);
        if w > 0.0 && h > 0.0 {
            w * h
        } else {
            0.0
        }
    }
    fn touches(&self, o: &Rect) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
    fn contains(&self, o: &Rect, tol: f32) -> bool {
        o.x0 >= self.x0 - tol && o.y0 >= self.y0 - tol && o.x1 <= self.x1 + tol && o.y1 <= self.y1 + tol
    }
    fn norm(&self, w: f32, h: f32) -> [f32; 4] {
        [(self.x0 / w).clamp(0.0, 1.0), (self.y0 / h).clamp(0.0, 1.0), (self.x1 / w).clamp(0.0, 1.0), (self.y1 / h).clamp(0.0, 1.0)]
    }
}

/// Twips (1/20 pt).
fn tw(pt: f32) -> i64 {
    (pt * 20.0).round() as i64
}

/// EMU (1/12700 pt).
fn emu(pt: f32) -> i64 {
    (pt.max(0.0) * 12700.0).round() as i64
}

// ------------------------------------------------------------------ modelo

#[derive(Debug, Clone, Copy)]
struct Ln {
    x0: f32,
    x1: f32,
    base: f32,
    size: f32,
    hard: bool,
    chars: usize,
    sep: usize,
}

/// Parágrafo da página (pontos, y para baixo).
#[derive(Debug, Clone)]
struct Para {
    rect: Rect,
    lines: Vec<Ln>,
    runs: Vec<Run>,
    align: Align,
    /// 0 nenhum, 1 marcador, 2 número/letra.
    list: u8,
    marker: String,
    mx: f32,
    tx: f32,
    /// Maior tamanho de fonte.
    size: f32,
    /// Entrelinha (distância entre linhas de base).
    pitch: f32,
    heading: u8,
    rtl: bool,
}

impl Para {
    fn from_block(b: &Block, w: f32, h: f32) -> Para {
        let rect = Rect::from_norm(b.rect, w, h);
        let size = b.runs.iter().filter(|r| !r.text.trim().is_empty()).map(|r| r.size).fold(0.0f32, f32::max).max(1.0);
        let lines: Vec<Ln> = b
            .layout
            .lines
            .iter()
            .map(|l| Ln { x0: l.x0 * w, x1: l.x1 * w, base: l.base * h, size: l.size, hard: l.hard, chars: l.chars, sep: l.sep })
            .collect();
        let pitch = if lines.len() >= 2 {
            let mut d: Vec<f32> = lines.windows(2).map(|p| p[1].base - p[0].base).filter(|v| *v > 0.0).collect();
            d.sort_by(|a, b| a.total_cmp(b));
            d.get(d.len() / 2).copied().unwrap_or(size * 1.2)
        } else {
            (b.line_height.clamp(1.0, 2.0) * size).max(size * 1.15)
        };
        let rtl = {
            let t = b.text();
            let r = t.chars().filter(|c| matches!(*c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)).count();
            r * 2 > t.chars().filter(|c| c.is_alphabetic()).count().max(1)
        };
        let mut p = Para {
            rect,
            lines,
            runs: b.runs.clone(),
            align: b.align,
            list: b.layout.list,
            marker: b.layout.marker.clone(),
            mx: b.layout.marker_x * w,
            tx: b.layout.text_x * w,
            size,
            pitch: pitch.max(size * 0.95),
            heading: 0,
            rtl,
        };
        if p.lines.is_empty() {
            // sem detalhes de linha: uma linha com a caixa inteira
            p.lines.push(Ln { x0: rect.x0, x1: rect.x1, base: rect.y1 - size * 0.22, size, hard: false, chars: b.text().chars().count(), sep: 0 });
        }
        p
    }
    fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
    fn first_base(&self) -> f32 {
        self.lines.first().map(|l| l.base).unwrap_or(self.rect.y1)
    }
    fn last_base(&self) -> f32 {
        self.lines.last().map(|l| l.base).unwrap_or(self.rect.y1)
    }
    /// Topo e base da caixa do parágrafo no Word (entrelinha exata: a linha de
    /// base fica a 80% da altura da linha).
    fn top(&self) -> f32 {
        self.first_base() - 0.8 * self.pitch
    }
    fn bottom(&self) -> f32 {
        self.last_base() + 0.2 * self.pitch
    }
    fn left(&self) -> f32 {
        if self.list > 0 && self.mx > 0.0 {
            return self.mx.min(self.rect.x0);
        }
        self.lines.iter().map(|l| l.x0).fold(f32::MAX, f32::min).min(self.rect.x0.max(0.0))
    }
}

#[derive(Debug, Clone, Default)]
struct Borders {
    /// Espessura (oitavos de ponto) e cor; None = sem borda.
    top: Option<(u32, u32)>,
    bottom: Option<(u32, u32)>,
    left: Option<(u32, u32)>,
    right: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Default)]
struct Cell {
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    items: Vec<usize>,
    borders: Borders,
    fill: Option<u32>,
}

/// Tabela da página (grade).
#[derive(Debug, Clone, Default)]
struct Table {
    rect: Rect,
    xs: Vec<f32>,
    ys: Vec<f32>,
    cells: Vec<Cell>,
    /// Linhas de cabeçalho repetidas em cada página.
    header_rows: usize,
    /// Margem interna esquerda/direita das células.
    pad: f32,
    /// Parágrafos das células (índices em `Cell::items`).
    paras: Vec<Para>,
}

#[derive(Debug, Clone)]
struct Pic {
    rect: Rect,
    media: usize,
    float: bool,
}

#[derive(Debug, Clone)]
struct Rule {
    rect: Rect,
    color: u32,
    thick: f32,
}

#[derive(Debug, Clone)]
enum Item {
    Para(Para),
    Table(Table),
    Pic(Pic),
    Rule(Rule),
}

impl Item {
    fn rect(&self) -> Rect {
        match self {
            Item::Para(p) => p.rect,
            Item::Table(t) => t.rect,
            Item::Pic(p) => p.rect,
            Item::Rule(r) => r.rect,
        }
    }
    /// Topo/base como o Word vai dispor.
    fn top(&self) -> f32 {
        match self {
            Item::Para(p) => p.top(),
            Item::Rule(r) => r.rect.y0 - 1.0,
            i => i.rect().y0,
        }
    }
    fn bottom(&self) -> f32 {
        match self {
            Item::Para(p) => p.bottom(),
            Item::Pic(p) => p.rect.y1 + 0.3,
            Item::Rule(r) => r.rect.y0 + r.thick,
            i => i.rect().y1,
        }
    }
}

struct Media {
    data: Vec<u8>,
    ext: &'static str,
}

struct PageModel {
    w: f32,
    h: f32,
    items: Vec<Item>,
    floats: Vec<Pic>,
    header: Vec<Para>,
    footer: Vec<Para>,
    links: Vec<Annot>,
    /// Começa na página anterior (tabela ou parágrafo que continua).
    continues: bool,
    scanned: bool,
    /// Campos de formulário como caixas de texto.
    boxes: Vec<FieldBox>,
}

/// Campo de formulário (AcroForm) convertido em caixa de texto editável.
#[derive(Debug, Clone)]
struct FieldBox {
    rect: Rect,
    text: String,
    size: f32,
    center: bool,
    border: Option<u32>,
    fill: Option<u32>,
}

// ------------------------------------------------------------------ opções e relatório

#[derive(Debug, Clone)]
pub struct Options {
    /// Cabeçalhos e rodapés repetidos viram cabeçalho/rodapé do Word.
    pub headers: bool,
    /// Imagens e desenhos.
    pub images: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { headers: true, images: true }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub pages: usize,
    pub paragraphs: usize,
    pub tables: usize,
    pub images: usize,
    pub lists: usize,
    pub headings: usize,
    /// Páginas sem texto (digitalizadas), base 1.
    pub scanned: Vec<usize>,
    pub notes: Vec<String>,
}

// ------------------------------------------------------------------ entrada

/// Converte o PDF. `progress` recebe 0..1 e devolve `false` para cancelar.
pub fn convert(pdf: &Path, opts: &Options, progress: &mut dyn FnMut(f32) -> bool) -> Result<(Vec<u8>, Report)> {
    let doc = PdfDoc::open(pdf, None).map_err(|e| {
        if e.needs_password {
            "O PDF está protegido por senha; tire a senha no FiPDF antes de converter.".to_string()
        } else {
            e.message
        }
    })?;
    let ses = Session::open(pdf, None)?;
    let n = ses.page_count();
    if n == 0 {
        return Err("O PDF não tem páginas.".into());
    }
    let mut media: Vec<Media> = Vec::new();
    let mut media_by_hash: HashMap<u64, usize> = HashMap::new();
    let mut pages: Vec<PageModel> = Vec::with_capacity(n);
    let mut report = Report { pages: n, ..Default::default() };
    for i in 0..n {
        pages.push(read_page(&doc, &ses, i, opts, &mut media, &mut media_by_hash, &mut report));
        if !progress((i + 1) as f32 / n as f32 * 0.85) {
            return Err(super::exec::CANCELLED.into());
        }
    }
    if opts.headers {
        headers_footers(&mut pages);
    }
    join_pages(&mut pages);
    let body = body_size(&pages);
    headings(&mut pages, body.1);
    let compat = if made_by_word(pdf) { 15 } else { 14 };
    let data = write_docx(&pages, &media, body, compat, &mut report)?;
    progress(1.0);
    report.scanned = pages.iter().enumerate().filter(|(_, p)| p.scanned).map(|(i, _)| i + 1).collect();
    Ok((data, report))
}

/// Justificado de verdade: as linhas cheias (menos a última e as quebradas
/// à mão) terminam todas no mesmo x.
fn justified(p: &Para) -> bool {
    let body: Vec<f32> = p.lines[..p.lines.len().saturating_sub(1)].iter().filter(|l| !l.hard).map(|l| l.x1).collect();
    let spread = body.iter().copied().fold(f32::MIN, f32::max) - body.iter().copied().fold(f32::MAX, f32::min);
    !(body.len() >= 2 && spread > 1.2)
}

/// Borda direita provável de um parágrafo em bandeira (ver `Writer::para`).
fn ragged_edge(p: &Para) -> f32 {
    let text: Vec<char> = p.text().chars().collect();
    let lower = p.lines.iter().map(|l| l.x1).fold(f32::MIN, f32::max);
    let mut upper = f32::MAX;
    let mut pos = 0usize;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for l in &p.lines {
        let a = pos.min(text.len());
        let b = (pos + l.chars).min(text.len());
        spans.push((a, b));
        pos = b + l.sep;
    }
    for i in 0..p.lines.len().saturating_sub(1) {
        let (l, n) = (&p.lines[i], &p.lines[i + 1]);
        if l.hard || l.sep == 0 {
            continue;
        }
        let (a, b) = spans[i + 1];
        if b <= a {
            continue;
        }
        let line: &[char] = &text[a..b];
        let word = line.iter().take_while(|c| !c.is_whitespace()).count();
        if word == 0 {
            continue;
        }
        // largura média por caractere da linha seguinte
        let per = (n.x1 - n.x0) / line.len() as f32;
        let fit = l.x1 + l.size * 0.25 + per * word as f32;
        upper = upper.min(fit);
    }
    if upper == f32::MAX || upper <= lower {
        return lower + p.size * 0.3;
    }
    lower + (upper - lower) * 0.5
}

/// O PDF saiu do Microsoft Word? O Word 2013+ (modo de compatibilidade 15)
/// encolhe os espaços das linhas justificadas para caber mais uma palavra;
/// os outros geradores (LibreOffice, navegadores, TeX) não. O modo do DOCX
/// segue o gerador para o texto justificado quebrar nas mesmas palavras.
fn made_by_word(pdf: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(pdf) else { return false };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::new();
    let chunk = 1u64 << 20;
    let mut head = vec![0u8; chunk.min(len) as usize];
    if f.read_exact(&mut head).is_ok() {
        buf.extend_from_slice(&head);
    }
    if len > chunk {
        let start = len.saturating_sub(chunk).max(chunk);
        if f.seek(SeekFrom::Start(start)).is_ok() {
            let mut tail = Vec::new();
            let _ = f.take(chunk).read_to_end(&mut tail);
            buf.extend_from_slice(&tail);
        }
    }
    let utf16 = |s: &str| -> Vec<u8> { s.bytes().flat_map(|b| [0u8, b]).collect() };
    let has = |needle: &[u8]| buf.windows(needle.len()).any(|w| w == needle);
    (has(b"Microsoft") && has(b"Word")) || (has(&utf16("Microsoft")) && has(&utf16("Word")))
}

/// Confere o DOCX gerado (pacote e XML completos).
pub fn verify(data: &[u8]) -> Result<usize> {
    check_package(data, &["[Content_Types].xml", "word/document.xml", "word/styles.xml", "word/_rels/document.xml.rels"])
}

// ------------------------------------------------------------------ leitura de uma página

fn png_of(img: &Image) -> Option<Vec<u8>> {
    img.encode(ImageFormat::Png, 0).ok()
}

fn solid_png(rgb: u32) -> Vec<u8> {
    let px = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255];
    let data: Vec<u8> = px.iter().copied().cycle().take(4 * 4 * 4).collect();
    Image::from_rgba(4, 4, &data).ok().and_then(|i| png_of(&i)).unwrap_or_default()
}

fn jpeg_is_cmyk(d: &[u8]) -> bool {
    // procura o SOF e lê o número de componentes
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = d[i + 1];
        if (0xC0..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
            return d[i + 9] == 4;
        }
        let len = ((d[i + 2] as usize) << 8) | d[i + 3] as usize;
        i += 2 + len;
    }
    false
}

fn hash(d: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    d.hash(&mut h);
    h.finish()
}

fn add_media(media: &mut Vec<Media>, by_hash: &mut HashMap<u64, usize>, data: Vec<u8>, ext: &'static str) -> usize {
    let k = hash(&data);
    if let Some(&i) = by_hash.get(&k) {
        return i;
    }
    media.push(Media { data, ext });
    by_hash.insert(k, media.len() - 1);
    media.len() - 1
}

/// Campos de formulário: valor, borda e fundo como aparecem na página.
fn field_boxes(doc: &PdfDoc, page: usize, info: &crate::edit::PageInfo, w: f32, h: f32) -> Vec<FieldBox> {
    let mut out = Vec::new();
    for f in &info.fields {
        let Some(a) = info.links.get(f.annot) else { continue };
        let rect = Rect::from_norm(a.rect, w, h);
        if rect.w() < 2.0 || rect.h() < 2.0 || f.kind == "button" || f.kind == "sig" {
            continue;
        }
        let (text, center) = match f.kind.as_str() {
            "check" | "radio" => {
                let on = !f.value.is_empty() && f.value != "Off" && (f.on.is_empty() || f.value == f.on);
                (if on { "\u{2713}".to_string() } else { String::new() }, true)
            }
            _ => (f.value.clone(), false),
        };
        // cores lidas da aparência do campo
        let (mut border, mut fill) = (None, None);
        if let Ok(img) = doc.render_region(page, a.rect, 144.0, true, false) {
            let (iw, ih) = (img.width() as i32, img.height() as i32);
            let px = img.pixels();
            let at = |x: i32, y: i32| -> u32 {
                let o = ((y.clamp(0, ih - 1) * iw + x.clamp(0, iw - 1)) * 4) as usize;
                (px[o] as u32) << 16 | (px[o + 1] as u32) << 8 | px[o + 2] as u32
            };
            let lum = |c: u32| ((c >> 16) & 255) as f32 * 0.3 + ((c >> 8) & 255) as f32 * 0.59 + (c & 255) as f32 * 0.11;
            let inner = at(iw - 1 - (iw / 10).clamp(3, 8), (ih / 5).clamp(2, 6));
            if inner != 0xFFFFFF {
                fill = Some(inner);
            }
            // borda: o pixel mais escuro nos 2 primeiros da esquerda e do topo
            let cands = [at(0, ih / 2), at(1, ih / 2), at(iw / 2, 0), at(iw / 2, 1), at(iw - 1, ih / 2), at(iw / 2, ih - 1)];
            let dark = cands.iter().copied().min_by(|a, b| lum(*a).total_cmp(&lum(*b))).unwrap_or(inner);
            if lum(inner) - lum(dark) > 40.0 {
                border = Some(dark);
            }
        }
        let size = if center { (rect.h() * 0.9).clamp(6.0, 14.0) } else { (rect.h() * 0.5).clamp(6.0, 10.0) };
        out.push(FieldBox { rect, text, size: (size * 2.0).round() / 2.0, center, border, fill });
    }
    out
}

/// Desenho da região em PNG: com o texto de dentro ou só os gráficos.
fn raster(doc: &PdfDoc, page: usize, r: Rect, pw: f32, ph: f32, with_text: bool) -> Option<Vec<u8>> {
    raster_at(doc, page, r, pw, ph, with_text, 220.0)
}

fn raster_at(doc: &PdfDoc, page: usize, r: Rect, pw: f32, ph: f32, with_text: bool, max_dpi: f32) -> Option<Vec<u8>> {
    let side = r.w().max(r.h()).max(1.0);
    let dpi = (2400.0 / side * 72.0).clamp(72.0, max_dpi) as f64;
    let n = r.norm(pw, ph);
    if !with_text {
        let flags = extract::PATHS | extract::IMAGES;
        if let Ok(pdf) = doc.extract_pdf(page, n, flags) {
            if let Ok(d) = PdfDoc::open_memory(&pdf, None) {
                if let Ok(img) = d.render_region(0, [0.0, 0.0, 1.0, 1.0], dpi, false, true) {
                    return png_of(&img);
                }
            }
        }
    }
    doc.render_region(page, n, dpi, false, true).ok().and_then(|i| png_of(&i))
}

fn read_page(
    doc: &PdfDoc,
    ses: &Session,
    page: usize,
    opts: &Options,
    media: &mut Vec<Media>,
    by_hash: &mut HashMap<u64, usize>,
    report: &mut Report,
) -> PageModel {
    let (info, blocks) = ses.blocks(page).unwrap_or_default();
    let (mut w, mut h) = (info.width, info.height);
    if w <= 0.0 || h <= 0.0 {
        let (a, b) = doc.page_size(page).unwrap_or((595.0, 842.0));
        (w, h) = (a as f32, b as f32);
    }
    let mut pm = PageModel { w, h, items: Vec::new(), floats: Vec::new(), header: Vec::new(), footer: Vec::new(), links: info.links.clone(), continues: false, scanned: false, boxes: Vec::new() };

    // parágrafos soltos e por tabela
    let mut paras: Vec<Para> = Vec::new();
    let mut cell_paras: BTreeMap<usize, Vec<(edit_cell::Pos, Para)>> = BTreeMap::new();
    let mut rotated: Vec<Rect> = Vec::new();
    for b in &blocks {
        if b.text().trim().is_empty() {
            continue;
        }
        if b.layout.rotated {
            rotated.push(Rect::from_norm(b.rect, w, h));
            continue;
        }
        let p = Para::from_block(b, w, h);
        match b.cell {
            Some(c) if info.tables.iter().any(|t| t.id == c.table) => {
                cell_paras.entry(c.table).or_default().push((edit_cell::Pos { r0: c.r0, r1: c.r1, c0: c.c0, c1: c.c1 }, p));
            }
            _ => paras.push(p),
        }
    }

    // objetos gráficos: milhares deles (mapas, gráficos técnicos) tornam cada
    // renderização da página lenta; aí a parte gráfica vira uma imagem só
    let mut objs = if opts.images { ses.objects(page).unwrap_or_default() } else { Vec::new() };
    let heavy = objs.len() > 4000;

    // tabelas: uma célula só com texto não é tabela (moldura, caixa de destaque)
    let mut tables: Vec<(Table, Vec<Para>)> = Vec::new();
    let mut table_rects: Vec<Rect> = Vec::new();
    let mut render: Option<Image> = None;
    for t in &info.tables {
        let rect = Rect::from_norm(t.rect, w, h);
        let ps = cell_paras.remove(&t.id).unwrap_or_default();
        table_rects.push(rect);
        if t.rows * t.cols <= 1 || ps.len() < 2 && t.rows * t.cols < 2 {
            paras.extend(ps.into_iter().map(|(_, p)| p));
            continue;
        }
        let xs: Vec<f32> = t.col_edges.iter().map(|f| rect.x0 + f * rect.w()).collect();
        let ys: Vec<f32> = t.row_edges.iter().map(|f| rect.y0 + f * rect.h()).collect();
        if xs.len() < 2 || ys.len() < 2 {
            paras.extend(ps.into_iter().map(|(_, p)| p));
            continue;
        }
        if render.is_none() && !heavy {
            // 288 dpi: uma borda de 0,5 pt cobre ao menos 1 pixel inteiro (cor real)
            render = doc.render_dpi(page, 288.0).ok();
        }
        let tb = build_table(rect, xs, ys, &ps, render.as_ref(), w, h);
        tables.push((tb, ps.into_iter().map(|(_, p)| p).collect()));
    }
    // tabelas sem grade com parágrafos órfãos
    for (_, ps) in cell_paras {
        paras.extend(ps.into_iter().map(|(_, p)| p));
    }

    // objetos gráficos
    let mut imgs = if opts.images { doc.page_images(page).unwrap_or_default() } else { Vec::new() };
    let page_rect = Rect::new(0.0, 0.0, w, h);
    // página pesada: a parte gráfica inteira vira uma imagem de fundo; o
    // texto continua editável por cima
    if heavy {
        objs.clear();
        imgs.clear();
    }
    let had_image = imgs.iter().any(|im| Rect::from_norm(im.rect, w, h).area() > 0.5 * page_rect.area());
    let in_table = |r: &Rect| table_rects.iter().any(|t| t.grow(2.0).contains(r, 0.0));
    let all_lines: Vec<(Ln, Rect)> = paras.iter().filter(|p| p.runs.iter().any(|r| r.underline)).flat_map(|p| p.lines.iter().map(move |l| (*l, p.rect))).collect();
    let mut rules: Vec<Rule> = Vec::new();
    let mut shapes: Vec<(Rect, Option<u32>, usize)> = Vec::new(); // caixa, cor sólida, pinturas
    for o in objs.iter().filter(|o| !o.is_image()) {
        let r = Rect::from_norm(o.rect, w, h);
        if r.w() < 1.5 && r.h() < 1.5 || in_table(&r) {
            continue;
        }
        // fundo branco da página inteira
        if r.area() > 0.85 * page_rect.area() && o.fill.is_some_and(|c| c == 0xFFFFFF) {
            continue;
        }
        let horizontal = r.h() <= 4.0 && r.w() >= 12.0;
        if horizontal {
            // sublinhado de um trecho de texto: já vem no estilo do texto
            let under = all_lines.iter().any(|(l, _)| {
                let ov = r.x1.min(l.x1) - r.x0.max(l.x0);
                (r.y0 - l.base) > -1.0 && (r.y0 - l.base) < l.size * 0.35 + 2.0 && ov > 0.5 * r.w()
            });
            if under {
                continue;
            }
            let color = o.fill.or(o.stroke).unwrap_or(0);
            rules.push(Rule { rect: r, color, thick: r.h().max(o.line_width).max(0.5) });
            continue;
        }
        let solid = if o.paints <= 2 && o.kind != "grupo" { o.fill.filter(|_| o.stroke.is_none() || o.line_width < 0.6) } else { None };
        shapes.push((r, solid, o.paints.max(1)));
    }
    // marcadores de lista desenhados (círculos/quadrados pequenos)
    shapes.retain(|(r, _, _)| !(r.w() < 8.0 && r.h() < 8.0 && paras.iter().any(|p| p.list > 0 && (r.x0 - p.mx).abs() < 4.0 && r.y0 >= p.rect.y0 - 2.0 && r.y1 <= p.rect.y1 + 2.0)));

    // agrupa desenhos que se tocam
    let mut clusters: Vec<(Rect, Vec<usize>)> = Vec::new();
    for (i, (r, _, _)) in shapes.iter().enumerate() {
        let g = r.grow(2.0);
        let hits: Vec<usize> = clusters.iter().enumerate().filter(|(_, c)| c.0.touches(&g)).map(|(k, _)| k).collect();
        if hits.is_empty() {
            clusters.push((*r, vec![i]));
        } else {
            let k0 = hits[0];
            clusters[k0].0 = clusters[k0].0.union(r);
            clusters[k0].1.push(i);
            for &k in hits[1..].iter().rev() {
                let (cr, ci) = clusters.remove(k);
                clusters[k0].0 = clusters[k0].0.union(&cr);
                clusters[k0].1.extend(ci);
            }
        }
    }

    let mut pics: Vec<Pic> = Vec::new();
    let mut taken_imgs: BTreeSet<usize> = BTreeSet::new();
    // página a 72 dpi para conferir se uma forma de cor sólida é mesmo um
    // retângulo (os quatro cantos com a cor do preenchimento)
    let mut low: Option<Option<Image>> = None;
    for (cr, members) in &clusters {
        // painéis: retângulos de cor sólida atrás do texto (o mesmo retângulo
        // pintado duas vezes conta uma vez)
        if members.iter().all(|&k| shapes[k].1.is_some()) && members.len() <= 64 {
            let mut rects: Vec<(Rect, u32)> = Vec::new();
            for &k in members {
                let (r, c, _) = shapes[k];
                let c = c.unwrap_or(0);
                if !rects.iter().any(|(q, qc)| *qc == c && (q.x0 - r.x0).abs() < 0.5 && (q.y0 - r.y0).abs() < 0.5 && (q.x1 - r.x1).abs() < 0.5 && (q.y1 - r.y1).abs() < 0.5) {
                    rects.push((r, c));
                }
            }
            // vizinhos da mesma cor e mesma faixa viram um só (sem frestas)
            rects.sort_by(|a, b| a.0.y0.total_cmp(&b.0.y0).then(a.0.x0.total_cmp(&b.0.x0)));
            let mut merged: Vec<(Rect, u32)> = Vec::new();
            for (r, c) in rects {
                if let Some((q, qc)) = merged.last_mut() {
                    let row = (q.y0 - r.y0).abs() < 0.6 && (q.y1 - r.y1).abs() < 0.6 && r.x0 <= q.x1 + 1.5 && r.x0 >= q.x0;
                    let col = (q.x0 - r.x0).abs() < 0.6 && (q.x1 - r.x1).abs() < 0.6 && r.y0 <= q.y1 + 1.5 && r.y0 >= q.y0;
                    if *qc == c && (row || col) {
                        *q = q.union(&r);
                        continue;
                    }
                }
                merged.push((r, c));
            }
            let rects = merged;
            // reaproveita a renderização das tabelas, se houver
            let img = low.get_or_insert_with(|| match render.take() {
                Some(r) => Some(r),
                None => doc.render_dpi(page, 72.0).ok(),
            });
            let few = rects.len() <= 12;
            let rectangular = |r: &Rect, c: u32| -> bool {
                let Some(img) = img.as_ref() else { return rects.len() == 1 };
                let (iw, ih) = (img.width() as f32, img.height() as f32);
                let px = img.pixels();
                let (sx, sy) = (iw / w, ih / h);
                if r.w() < 6.0 || r.h() < 6.0 {
                    return true;
                }
                [(r.x0 + 1.5, r.y0 + 1.5), (r.x1 - 1.5, r.y0 + 1.5), (r.x0 + 1.5, r.y1 - 1.5), (r.x1 - 1.5, r.y1 - 1.5)].iter().all(|&(x, y)| {
                    let xi = ((x * sx) as usize).min(img.width() as usize - 1);
                    let yi = ((y * sy) as usize).min(img.height() as usize - 1);
                    let o = (yi * img.width() as usize + xi) * 4;
                    let want = [(c >> 16) as u8, (c >> 8) as u8, c as u8];
                    (0..3).all(|j| (px[o + j] as i32 - want[j] as i32).abs() <= 24)
                })
            };
            if few && rects.iter().all(|(r, c)| rectangular(r, *c)) {
                for (r, c) in rects {
                    let m = add_media(media, by_hash, solid_png(c), "png");
                    pics.push(Pic { rect: r, media: m, float: true });
                }
                continue;
            }
        }
        // figura (gráfico, logotipo vetorial): imagens por cima entram junto
        let mut rect = *cr;
        for (k, im) in imgs.iter().enumerate() {
            let ir = Rect::from_norm(im.rect, w, h);
            if ir.inter(&rect) > 0.5 * ir.area() {
                rect = rect.union(&ir);
                taken_imgs.insert(k);
            }
        }
        let inner: Vec<usize> = (0..paras.len()).filter(|&i| rect.contains(&paras[i].rect, 1.0)).collect();
        let partial = paras.iter().enumerate().any(|(i, p)| !inner.contains(&i) && p.rect.inter(&rect) > 0.0);
        let with_text = !inner.is_empty() && !partial && members.len() + inner.len() > 2;
        let Some(png) = raster(doc, page, rect, w, h, with_text) else { continue };
        if with_text {
            for i in inner.into_iter().rev() {
                paras.remove(i);
            }
        }
        let m = add_media(media, by_hash, png, "png");
        pics.push(Pic { rect, media: m, float: false });
    }
    // imagens
    for (k, im) in imgs.iter().enumerate() {
        if taken_imgs.contains(&k) {
            continue;
        }
        let r = Rect::from_norm(im.rect, w, h);
        if r.w() < 3.0 || r.h() < 3.0 || in_table(&r) && r.area() < 4.0 {
            continue;
        }
        let aspect_ok = im.pixel_w > 0 && im.pixel_h > 0 && {
            let a = im.pixel_w as f32 / im.pixel_h as f32;
            let b = r.w() / r.h().max(0.1);
            // recorte ou giro: vai como desenho
            (a / b - 1.0).abs() < 0.03
        };
        let mut got: Option<(Vec<u8>, &'static str)> = None;
        if aspect_ok {
            if let Ok((data, jpeg)) = doc.image_file(page, im.index) {
                if jpeg && !jpeg_is_cmyk(&data) {
                    got = Some((data, "jpeg"));
                } else if !jpeg {
                    got = Some((data, "png"));
                } else if let Ok(px) = doc.image_pixels(page, im.index) {
                    got = px.encode(ImageFormat::Jpeg, 92).ok().map(|d| (d, "jpeg"));
                }
            }
        }
        if got.is_none() {
            got = raster(doc, page, r, w, h, false).map(|d| (d, "png"));
        }
        let Some((data, ext)) = got else { continue };
        let m = add_media(media, by_hash, data, ext);
        pics.push(Pic { rect: r, media: m, float: false });
    }
    // texto girado: vai como imagem no mesmo lugar
    for r in rotated {
        if let Some(png) = raster(doc, page, r.grow(1.0), w, h, true) {
            let m = add_media(media, by_hash, png, "png");
            pics.push(Pic { rect: r.grow(1.0), media: m, float: true });
        }
    }

    if heavy {
        // milhares de vetores: o desenho custa por pixel, 150 dpi bastam
        if let Some(png) = raster_at(doc, page, page_rect, w, h, false, 150.0) {
            let m = add_media(media, by_hash, png, "png");
            pics.push(Pic { rect: page_rect, media: m, float: true });
        }
    }
    // página digitalizada com OCR: o texto reconhecido substitui a imagem
    let text_chars: usize = paras.iter().map(|p| p.text().chars().count()).sum::<usize>() + tables.iter().map(|(_, ps)| ps.len()).sum::<usize>();
    let big: Vec<usize> = (0..pics.len()).filter(|&i| pics[i].rect.area() > 0.7 * page_rect.area()).collect();
    if text_chars == 0 && !big.is_empty() && had_image {
        pm.scanned = true;
    }
    let ocr = paras.iter().filter(|p| p.runs.iter().any(|r| r.family.contains("GlyphLess"))).count();
    if ocr > 0 && ocr * 2 >= paras.len() && !big.is_empty() {
        for i in big.into_iter().rev() {
            pics.remove(i);
        }
        for p in paras.iter_mut() {
            ocr_clean(p);
        }
        if !report.notes.iter().any(|n| n.contains("OCR")) {
            report.notes.push("Páginas digitalizadas com OCR: foi usado o texto reconhecido (confira a digitação).".into());
        }
    }

    // flutuante: sobre o texto, fundo grande ou sangrando para fora da página
    for p in pics.iter_mut() {
        if p.float {
            continue;
        }
        let r = p.rect;
        let over_text = paras.iter().any(|q| q.rect.inter(&r) > 0.15 * q.rect.area().min(r.area()));
        let bleed = r.x0 < 0.02 * w || r.x1 > 0.98 * w || r.y0 < 0.015 * h || r.y1 > 0.985 * h;
        let huge = r.area() > 0.6 * page_rect.area();
        let over_table = table_rects.iter().any(|t| t.inter(&r) > 0.1 * r.area());
        p.float = over_text || bleed || huge || over_table;
    }
    // figuras sobrepostas entre si: a menor flutua
    for i in 0..pics.len() {
        for j in 0..pics.len() {
            if i != j && !pics[i].float && !pics[j].float && pics[i].rect.inter(&pics[j].rect) > 0.2 * pics[i].rect.area().min(pics[j].rect.area()) {
                let k = if pics[i].rect.area() < pics[j].rect.area() { i } else { j };
                pics[k].float = true;
            }
        }
    }
    // linhas sobre outras coisas também flutuam (como imagem)
    let mut keep_rules = Vec::new();
    for r in rules {
        let over = paras.iter().any(|p| p.rect.inter(&r.rect.grow(0.5)) > 0.0) || pics.iter().any(|p| !p.float && p.rect.inter(&r.rect) > 0.0);
        let side = r.rect.x0 < 0.02 * w || r.rect.x1 > 0.98 * w;
        if over || side {
            let m = add_media(media, by_hash, solid_png(r.color), "png");
            pm.floats.push(Pic { rect: Rect { y1: r.rect.y0 + r.thick.max(0.5), ..r.rect }, media: m, float: true });
        } else {
            keep_rules.push(r);
        }
    }

    report.images += pics.len();
    for p in pics {
        if p.float {
            pm.floats.push(p);
        } else {
            pm.items.push(Item::Pic(p));
        }
    }
    for (mut t, ps) in tables {
        t.paras = ps;
        attach_cells(&mut t);
        pm.items.push(Item::Table(t));
        report.tables += 1;
    }
    for p in paras {
        pm.items.push(Item::Para(p));
    }
    for r in keep_rules {
        pm.items.push(Item::Rule(r));
    }
    pm.items.sort_by(|a, b| a.rect().y0.total_cmp(&b.rect().y0));
    pm.boxes = field_boxes(doc, page, &info, w, h);
    pm
}

mod edit_cell {
    #[derive(Debug, Clone, Copy)]
    pub struct Pos {
        pub r0: usize,
        pub r1: usize,
        pub c0: usize,
        pub c1: usize,
    }
}

fn ocr_clean(p: &mut Para) {
    let mut sizes: Vec<f32> = p.runs.iter().filter(|r| r.text.trim().chars().count() > 1).map(|r| r.size).collect();
    if sizes.is_empty() {
        sizes = p.runs.iter().map(|r| r.size).collect();
    }
    sizes.sort_by(|a, b| a.total_cmp(b));
    let s = sizes.get(sizes.len() / 2).copied().unwrap_or(11.0).round().clamp(6.0, 40.0);
    for r in p.runs.iter_mut() {
        r.family = "Arial".into();
        r.size = s;
        r.color = 0;
    }
    p.size = s;
}

fn build_table(rect: Rect, xs: Vec<f32>, ys: Vec<f32>, ps: &[(edit_cell::Pos, Para)], img: Option<&Image>, pw: f32, ph: f32) -> Table {
    let rows = ys.len() - 1;
    let cols = xs.len() - 1;
    // células: as que têm texto dão o tamanho (mescladas); o resto 1×1
    let mut cover = vec![vec![usize::MAX; cols]; rows];
    let mut cells: Vec<Cell> = Vec::new();
    for (pos, _) in ps {
        let (r0, r1, c0, c1) = (pos.r0.min(rows - 1), pos.r1.min(rows - 1), pos.c0.min(cols - 1), pos.c1.min(cols - 1));
        if cover[r0][c0] != usize::MAX {
            continue;
        }
        let k = cells.len();
        cells.push(Cell { r0, r1, c0, c1, ..Default::default() });
        for row in cover.iter_mut().take(r1 + 1).skip(r0) {
            for c in row.iter_mut().take(c1 + 1).skip(c0) {
                if *c == usize::MAX {
                    *c = k;
                }
            }
        }
    }
    for r in 0..rows {
        for c in 0..cols {
            if cover[r][c] == usize::MAX {
                cover[r][c] = cells.len();
                cells.push(Cell { r0: r, r1: r, c0: c, c1: c, ..Default::default() });
            }
        }
    }
    // bordas e fundo lidos da página
    if let Some(img) = img {
        let sx = img.width() as f32 / pw;
        let sy = img.height() as f32 / ph;
        let px = img.pixels();
        let iw = img.width() as i32;
        let ih = img.height() as i32;
        let get = |x: f32, y: f32| -> [u8; 3] {
            let xi = ((x * sx) as i32).clamp(0, iw - 1);
            let yi = ((y * sy) as i32).clamp(0, ih - 1);
            let o = ((yi * iw + xi) * 4) as usize;
            [px[o], px[o + 1], px[o + 2]]
        };
        let lum = |c: [u8; 3]| c[0] as f32 * 0.3 + c[1] as f32 * 0.59 + c[2] as f32 * 0.11;
        // borda ao longo de (x0,y0)-(x1,y1)
        let edge = |x0: f32, y0: f32, x1: f32, y1: f32| -> Option<(u32, u32)> {
            let horiz = (y1 - y0).abs() < (x1 - x0).abs();
            let mut hits = 0;
            let mut col = [0f32; 3];
            let mut thick = 0f32;
            for k in 1..6 {
                let t = k as f32 / 6.0;
                let (x, y) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
                let step = 1.0 / if horiz { sy } else { sx };
                let at = |d: f32| if horiz { get(x, y + d * step) } else { get(x + d * step, y) };
                // perfil de -8 a +8 px (2 pt a 288 dpi); fundo dos dois lados a 10 px
                let prof: Vec<[u8; 3]> = (-8..=8).map(|d| at(d as f32)).collect();
                let (bi, best) = prof.iter().enumerate().min_by(|a, b| lum(*a.1).total_cmp(&lum(*b.1))).map(|(i, c)| (i, *c)).unwrap();
                let bg = lum(at(-10.0)).min(lum(at(10.0)));
                let lb = lum(best);
                // a linha é mais escura que os dois lados (borda entre fundo escuro e claro não conta)
                if bg - lb > 40.0 {
                    // espessura pela "tinta": soma do escurecimento ao redor do
                    // mínimo dividida pelo escurecimento do pixel mais escuro
                    // (conta os pixels parcialmente cobertos pela metade)
                    let cut = bg - (bg - lb) * 0.1;
                    let mut ink = bg - lb;
                    let mut i = bi;
                    while i > 0 && lum(prof[i - 1]) < cut {
                        ink += bg - lum(prof[i - 1]);
                        i -= 1;
                    }
                    let mut i = bi;
                    while i + 1 < prof.len() && lum(prof[i + 1]) < cut {
                        ink += bg - lum(prof[i + 1]);
                        i += 1;
                    }
                    let n = ink / (bg - lb);
                    hits += 1;
                    col[0] += best[0] as f32;
                    col[1] += best[1] as f32;
                    col[2] += best[2] as f32;
                    thick += n;
                }
            }
            if hits >= 3 {
                let n = hits as f32;
                let rgb = ((col[0] / n) as u32) << 16 | ((col[1] / n) as u32) << 8 | (col[2] / n) as u32;
                let pt = thick / n / if horiz { sy } else { sx }.max(0.1);
                Some((((pt * 8.0).round() as u32).clamp(2, 24), rgb))
            } else {
                None
            }
        };
        for c in cells.iter_mut() {
            let (x0, x1, y0, y1) = (xs[c.c0], xs[c.c1 + 1], ys[c.r0], ys[c.r1 + 1]);
            c.borders.top = edge(x0, y0, x1, y0);
            c.borders.bottom = edge(x0, y1, x1, y1);
            c.borders.left = edge(x0, y0, x0, y1);
            c.borders.right = edge(x1, y0, x1, y1);
            // fundo: cor mais comum perto dos cantos e no meio das bordas
            let ins = 1.5f32;
            let pts = [
                (x0 + ins, y0 + ins),
                (x1 - ins, y0 + ins),
                (x0 + ins, y1 - ins),
                (x1 - ins, y1 - ins),
                ((x0 + x1) / 2.0, y0 + ins),
                ((x0 + x1) / 2.0, y1 - ins),
                (x0 + ins, (y0 + y1) / 2.0),
                (x1 - ins, (y0 + y1) / 2.0),
            ];
            let mut counts: HashMap<[u8; 3], (usize, [u32; 3])> = HashMap::new();
            for (x, y) in pts {
                let p = get(x, y);
                let q = [p[0] / 16, p[1] / 16, p[2] / 16];
                let e = counts.entry(q).or_insert((0, [0; 3]));
                e.0 += 1;
                e.1[0] += p[0] as u32;
                e.1[1] += p[1] as u32;
                e.1[2] += p[2] as u32;
            }
            if let Some((_, (n, s))) = counts.into_iter().max_by_key(|(_, (n, _))| *n) {
                let rgb = (s[0] / n as u32) << 16 | (s[1] / n as u32) << 8 | (s[2] / n as u32);
                let l = ((rgb >> 16) & 255) as f32 * 0.3 + ((rgb >> 8) & 255) as f32 * 0.59 + (rgb & 255) as f32 * 0.11;
                if n >= 4 && l < 248.0 {
                    c.fill = Some(rgb);
                }
            }
        }
    } else {
        for c in cells.iter_mut() {
            let b = Some((4, 0));
            c.borders = Borders { top: b, bottom: b, left: b, right: b };
        }
    }
    // margem interna: distância típica do texto à borda esquerda da célula
    let mut pads: Vec<f32> = ps.iter().filter(|(_, p)| p.align == Align::Left || p.align == Align::Justify).map(|(pos, p)| p.left() - xs[pos.c0.min(cols - 1)]).filter(|d| *d >= 0.0).collect();
    pads.sort_by(|a, b| a.total_cmp(b));
    let pad = pads.get(pads.len() / 4).copied().unwrap_or(4.0).clamp(0.0, 8.0);
    Table { rect, xs, ys, cells, header_rows: 0, pad, paras: Vec::new() }
}

/// Liga os parágrafos às células.
fn attach_cells(t: &mut Table) {
    let local = &t.paras;
    for (i, p) in local.iter().enumerate() {
        let cx = (p.rect.x0 + p.rect.x1) / 2.0;
        let cy = (p.rect.y0 + p.rect.y1) / 2.0;
        let pick = t.cells.iter().position(|c| cx >= t.xs[c.c0] - 1.0 && cx <= t.xs[c.c1 + 1] + 1.0 && cy >= t.ys[c.r0] - 1.0 && cy <= t.ys[c.r1 + 1] + 1.0);
        if let Some(k) = pick {
            t.cells[k].items.push(i);
        }
    }
    let local = &t.paras;
    for c in t.cells.iter_mut() {
        c.items.sort_by(|a, b| local[*a].rect.y0.total_cmp(&local[*b].rect.y0));
    }
}

// ------------------------------------------------------------------ cabeçalhos e rodapés

fn norm_key(t: &str) -> String {
    t.trim().to_lowercase().chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_page_number(t: &str) -> bool {
    let k = norm_key(t);
    let k = k.trim_matches(|c: char| !c.is_alphanumeric() && c != '#');
    let words = ["página", "pagina", "pág.", "pág", "page", "p.", "pg.", "folha", "fl."];
    let mut s = k.to_string();
    for w in words {
        if let Some(r) = s.strip_prefix(w) {
            s = r.trim().to_string();
        }
    }
    let s = s.replace(' ', "");
    let ok = |x: &str| !x.is_empty() && x.chars().all(|c| c == '#');
    if ok(&s) {
        return true;
    }
    for sep in ["de", "of", "/"] {
        if let Some((a, b)) = s.split_once(sep) {
            if ok(a) && ok(b) {
                return true;
            }
        }
    }
    false
}

fn headers_footers(pages: &mut [PageModel]) {
    let n = pages.len();
    if n < 2 {
        return;
    }
    // candidatos: parágrafos nas faixas de cima e de baixo
    #[derive(Clone)]
    struct Cand {
        page: usize,
        idx: usize,
        key: String,
        top: bool,
        y: f32,
        num: bool,
    }
    let mut cands: Vec<Cand> = Vec::new();
    for (pi, p) in pages.iter().enumerate() {
        for (k, it) in p.items.iter().enumerate() {
            let Item::Para(q) = it else { continue };
            let top = q.rect.y1 < 0.11 * p.h;
            let bot = q.rect.y0 > 0.89 * p.h;
            if !(top || bot) || q.lines.len() > 3 {
                continue;
            }
            let t = q.text();
            cands.push(Cand { page: pi, idx: k, key: norm_key(&t), top, y: if top { q.rect.y0 } else { p.h - q.rect.y1 }, num: is_page_number(&t) });
        }
    }
    let need = ((n as f32) * 0.4).ceil().max(2.0) as usize;
    let mut chosen: BTreeSet<(usize, usize)> = BTreeSet::new();
    for c in &cands {
        let same: BTreeSet<usize> = cands
            .iter()
            .filter(|d| d.top == c.top && (d.y - c.y).abs() < 12.0 && (d.key == c.key || (c.num && d.num)))
            .map(|d| d.page)
            .collect();
        if same.len() >= need {
            chosen.insert((c.page, c.idx));
        }
    }
    if chosen.is_empty() {
        return;
    }
    for (pi, p) in pages.iter_mut().enumerate() {
        let mut keep = Vec::new();
        for (k, it) in std::mem::take(&mut p.items).into_iter().enumerate() {
            if chosen.contains(&(pi, k)) {
                if let Item::Para(q) = it {
                    if q.rect.y1 < 0.5 * p.h {
                        p.header.push(q);
                    } else {
                        p.footer.push(q);
                    }
                }
            } else {
                keep.push(it);
            }
        }
        p.items = keep;
    }
}

// ------------------------------------------------------------------ continuação entre páginas

fn join_pages(pages: &mut [PageModel]) {
    for i in 1..pages.len() {
        let (a, b) = pages.split_at_mut(i);
        let prev = &mut a[i - 1];
        let cur = &mut b[0];
        if (prev.w - cur.w).abs() > 1.0 || (prev.h - cur.h).abs() > 1.0 {
            continue;
        }
        let (Some(Item::Table(t0)), Some(Item::Table(_))) = (prev.items.last(), cur.items.first()) else { continue };
        let t0 = t0.clone();
        let Some(Item::Table(t1)) = cur.items.first_mut() else { continue };
        // mesma grade de colunas e a tabela vai até o fim da página
        if t0.xs.len() != t1.xs.len() || t0.xs.iter().zip(&t1.xs).any(|(a, b)| (a - b).abs() > 2.0) {
            continue;
        }
        if t0.rect.y1 < prev.h * 0.75 || t1.rect.y0 > cur.h * 0.25 {
            continue;
        }
        // a 1ª linha repete o cabeçalho da tabela anterior: marca como
        // cabeçalho nas duas (o Word repete se a tabela crescer)
        let row0 = |t: &Table| -> String {
            let mut cs: Vec<&Cell> = t.cells.iter().filter(|c| c.r0 == 0).collect();
            cs.sort_by_key(|c| c.c0);
            cs.iter().flat_map(|c| c.items.iter()).map(|&k| t.paras[k].text()).collect::<Vec<_>>().join("|")
        };
        let h0 = row0(&t0);
        if !h0.trim().is_empty() && h0 == row0(t1) && t1.ys.len() > 2 {
            t1.header_rows = 1;
            if let Some(Item::Table(tp)) = prev.items.last_mut() {
                tp.header_rows = 1;
            }
        }
        cur.continues = true;
    }
}

// ------------------------------------------------------------------ estilo do corpo e títulos

/// Fonte e tamanho mais comuns (por caracteres).
fn body_size(pages: &[PageModel]) -> (String, f32) {
    let mut by: HashMap<(String, i32), usize> = HashMap::new();
    let mut count = |p: &Para| {
        for r in &p.runs {
            *by.entry((word_family(r).0, (r.size * 2.0).round() as i32)).or_default() += r.text.chars().count();
        }
    };
    for p in pages {
        for it in &p.items {
            match it {
                Item::Para(q) => count(q),
                Item::Table(t) => t.paras.iter().for_each(&mut count),
                _ => {}
            }
        }
    }
    by.into_iter().max_by_key(|(_, n)| *n).map(|((f, s), _)| (f, s as f32 / 2.0)).unwrap_or(("Calibri".into(), 11.0))
}

fn headings(pages: &mut [PageModel], body: f32) {
    let mut sizes: Vec<i32> = Vec::new();
    let is_head = |p: &Para| -> Option<i32> {
        let t = p.text();
        let t = t.trim();
        let len = t.chars().count();
        if p.lines.len() > 2 || len < 2 || len > 120 || t.ends_with(['.', ',', ';']) || p.list == 1 {
            return None;
        }
        if !t.chars().any(|c| c.is_alphabetic()) {
            return None;
        }
        let all_bold = p.runs.iter().filter(|r| !r.text.trim().is_empty()).all(|r| r.bold);
        if p.size >= body * 1.15 {
            Some((p.size * 2.0).round() as i32)
        } else if all_bold && p.size >= body * 0.98 && len <= 80 {
            Some((body * 2.0).round() as i32)
        } else {
            None
        }
    };
    for p in pages.iter() {
        for it in &p.items {
            if let Item::Para(q) = it {
                if let Some(s) = is_head(q) {
                    sizes.push(s);
                }
            }
        }
    }
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes.dedup();
    sizes.truncate(4);
    for p in pages.iter_mut() {
        for it in p.items.iter_mut() {
            if let Item::Para(q) = it {
                if let Some(s) = is_head(q) {
                    if let Some(l) = sizes.iter().position(|x| *x == s) {
                        q.heading = l as u8 + 1;
                    }
                }
            }
        }
    }
}

// ------------------------------------------------------------------ fontes

/// Nome da fonte no Word (as compatíveis em métrica voltam ao nome original).
/// Família para o Word de um trecho: estilos que no Windows são famílias à
/// parte ("Calibri Light", "Franklin Gothic Book", "Segoe UI Semibold",
/// "Arial Narrow") vêm do nome PostScript. O segundo valor diz que o peso já
/// está no nome (não marca negrito por cima).
fn word_family(r: &Run) -> (String, bool) {
    let base = word_font(&r.family);
    let ps = r.base_font.rsplit('+').next().unwrap_or("");
    let Some(cut) = ps.find(['-', ',']) else { return (base, false) };
    let style = &ps[cut + 1..];
    // "SemiBoldItalicMT" -> ["Semi", "Bold", "Italic", "MT"]
    let mut toks: Vec<String> = Vec::new();
    for c in style.chars() {
        if c.is_uppercase() && toks.last().is_some_and(|t| t.chars().last().is_some_and(|p| p.is_lowercase())) || toks.is_empty() {
            toks.push(String::new());
        }
        toks.last_mut().unwrap().push(c);
    }
    let mut name: Vec<&str> = Vec::new();
    let mut weight = false;
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].to_lowercase();
        let next = toks.get(i + 1).map(|x| x.to_lowercase()).unwrap_or_default();
        match (t.as_str(), next.as_str()) {
            ("semi", "bold") | ("demi", "bold") => {
                name.push("Semibold");
                weight = true;
                i += 1;
            }
            ("semi", "light") => {
                name.push("Semilight");
                i += 1;
            }
            ("extra", "light") | ("ultra", "light") => {
                name.push("ExtraLight");
                i += 1;
            }
            ("light", _) => name.push("Light"),
            ("book", _) => name.push("Book"),
            ("medium", _) => {
                name.push("Medium");
                weight = true;
            }
            ("demi", _) => {
                name.push("Demi");
                weight = true;
            }
            ("heavy", _) => {
                name.push("Heavy");
                weight = true;
            }
            ("black", _) => {
                name.push("Black");
                weight = true;
            }
            ("thin", _) => name.push("Thin"),
            ("narrow", _) => name.push("Narrow"),
            ("condensed", _) | ("cond", _) => name.push("Condensed"),
            _ => {}
        }
        i += 1;
    }
    if name.is_empty() || base.split(' ').any(|w| name.contains(&w)) {
        return (base, false);
    }
    // famílias livres equivalentes já mapeadas (Carlito -> Calibri) seguem o mapa
    (format!("{base} {}", name.join(" ")), weight)
}

fn word_font(family: &str) -> String {
    let f = family.trim();
    let base = f.split(['+']).next_back().unwrap_or(f);
    let lower = base.to_lowercase();
    let map = [
        ("carlito", "Calibri"),
        ("caladea", "Cambria"),
        ("liberation sans narrow", "Arial Narrow"),
        ("liberation sans", "Arial"),
        ("liberation serif", "Times New Roman"),
        ("liberation mono", "Courier New"),
        ("arimo", "Arial"),
        ("tinos", "Times New Roman"),
        ("cousine", "Courier New"),
        ("helvetica", "Arial"),
        ("times-roman", "Times New Roman"),
        ("times", "Times New Roman"),
        ("courier", "Courier New"),
        ("timesnewroman", "Times New Roman"),
        ("arialmt", "Arial"),
        ("glyphless", "Arial"),
    ];
    for (k, v) in map {
        if lower.starts_with(k) {
            return v.into();
        }
    }
    if base.is_empty() {
        "Calibri".into()
    } else {
        base.to_string()
    }
}

// ------------------------------------------------------------------ disposição (faixas e colunas)

#[derive(Debug, Clone)]
enum Seg {
    One(usize),
    /// Colunas lado a lado: bordas x das colunas e linhas (cada linha: uma
    /// lista de segmentos por coluna).
    Grid { xs: Vec<f32>, rows: Vec<(f32, f32, Vec<Vec<Seg>>)> },
}

fn seg_top(s: &Seg, items: &[Item]) -> f32 {
    match s {
        Seg::One(i) => items[*i].top(),
        Seg::Grid { rows, .. } => rows.first().map(|r| r.0).unwrap_or(0.0),
    }
}

fn seg_bottom(s: &Seg, items: &[Item]) -> f32 {
    match s {
        Seg::One(i) => items[*i].bottom(),
        Seg::Grid { rows, .. } => rows.last().map(|r| r.1).unwrap_or(0.0),
    }
}

fn flow_top(f: &[Seg], items: &[Item]) -> f32 {
    f.iter().map(|s| seg_top(s, items)).fold(f32::MAX, f32::min)
}

fn flow_bottom(f: &[Seg], items: &[Item]) -> f32 {
    f.iter().map(|s| seg_bottom(s, items)).fold(f32::MIN, f32::max)
}

/// Corte XY: faixas horizontais; dentro de cada faixa, colunas.
fn segment(ids: &[usize], items: &[Item], depth: usize) -> Vec<Seg> {
    let mut ids: Vec<usize> = ids.to_vec();
    ids.sort_by(|a, b| items[*a].rect().y0.total_cmp(&items[*b].rect().y0));
    // faixas
    let mut bands: Vec<(f32, Vec<usize>)> = Vec::new();
    for &i in &ids {
        let r = items[i].rect();
        match bands.last_mut() {
            Some((y1, v)) if r.y0 < *y1 - 0.8 => {
                *y1 = y1.max(r.y1);
                v.push(i);
            }
            _ => bands.push((r.y1, vec![i])),
        }
    }
    let mut out: Vec<Seg> = Vec::new();
    for (_, band) in bands {
        if band.len() == 1 || depth > 6 {
            let mut b = band.clone();
            b.sort_by(|a, c| items[*a].rect().y0.total_cmp(&items[*c].rect().y0));
            out.extend(b.into_iter().map(Seg::One));
            continue;
        }
        // colunas da faixa
        let mut xs: Vec<usize> = band.clone();
        xs.sort_by(|a, b| items[*a].rect().x0.total_cmp(&items[*b].rect().x0));
        let mut groups: Vec<(f32, f32, Vec<usize>)> = Vec::new();
        for i in xs {
            let r = items[i].rect();
            match groups.last_mut() {
                Some((_, x1, v)) if r.x0 < *x1 + 3.0 => {
                    *x1 = x1.max(r.x1);
                    v.push(i);
                }
                _ => groups.push((r.x0, r.x1, vec![i])),
            }
        }
        if groups.len() == 1 {
            // sobrepostos: na ordem vertical
            let mut b = band.clone();
            b.sort_by(|a, c| items[*a].top().total_cmp(&items[*c].top()));
            out.extend(b.into_iter().map(Seg::One));
            continue;
        }
        let top = band.iter().map(|&i| items[i].top()).fold(f32::MAX, f32::min);
        let bottom = band.iter().map(|&i| items[i].bottom()).fold(f32::MIN, f32::max);
        let cells: Vec<Vec<Seg>> = groups.iter().map(|g| segment(&g.2, items, depth + 1)).collect();
        let edges: Vec<(f32, f32)> = groups.iter().map(|g| (g.0, g.1)).collect();
        // junta com a faixa anterior se as colunas batem (tabela sem bordas)
        if let Some(Seg::Grid { xs, rows }) = out.last_mut() {
            let prev_bottom = rows.last().map(|r| r.1).unwrap_or(0.0);
            let line = band.iter().map(|&i| match &items[i] {
                Item::Para(p) => p.pitch,
                _ => 14.0,
            });
            let pitch = line.fold(0.0f32, f32::max).max(10.0);
            let same = xs.len() == edges.len() + 1
                && edges.iter().enumerate().all(|(k, (a, b))| {
                    let (c0, c1) = (xs[k], xs[k + 1]);
                    *a < c1 && *b > c0 - 1.0
                })
                && top - prev_bottom < pitch * 1.8;
            if same {
                for (k, (a, b)) in edges.iter().enumerate() {
                    xs[k] = xs[k].min(*a);
                    xs[k + 1] = xs[k + 1].max(*b);
                }
                rows.push((top, bottom, cells));
                continue;
            }
        }
        let mut xs: Vec<f32> = vec![edges[0].0];
        for e in &edges {
            xs.push(e.1);
        }
        out.push(Seg::Grid { xs, rows: vec![(top, bottom, cells)] });
    }
    // bordas finais das grades: meio do espaço entre colunas
    for s in out.iter_mut() {
        if let Seg::Grid { xs, rows } = s {
            // recalcula a partir do conteúdo
            let ncol = xs.len() - 1;
            let mut lo = vec![f32::MAX; ncol];
            let mut hi = vec![f32::MIN; ncol];
            for (_, _, cells) in rows.iter() {
                for (k, c) in cells.iter().enumerate() {
                    let (a, b) = flow_x(c, items);
                    lo[k] = lo[k].min(a);
                    hi[k] = hi[k].max(b);
                }
            }
            let mut e = vec![lo[0]];
            for k in 0..ncol - 1 {
                e.push((hi[k] + lo[k + 1]) / 2.0);
            }
            e.push(hi[ncol - 1]);
            *xs = e;
        }
    }
    out
}

fn flow_x(f: &[Seg], items: &[Item]) -> (f32, f32) {
    let mut a = f32::MAX;
    let mut b = f32::MIN;
    for s in f {
        match s {
            Seg::One(i) => {
                let r = items[*i].rect();
                let l = match &items[*i] {
                    Item::Para(p) => p.left(),
                    _ => r.x0,
                };
                a = a.min(l);
                b = b.max(r.x1);
            }
            Seg::Grid { xs, .. } => {
                a = a.min(xs[0]);
                b = b.max(*xs.last().unwrap());
            }
        }
    }
    (a, b)
}

// ------------------------------------------------------------------ escrita do DOCX

struct Num {
    /// (formato, sufixo) -> abstractNum
    abstracts: Vec<(String, String)>,
    /// numId -> (abstract, início)
    nums: Vec<(usize, u32)>,
}

impl Num {
    fn abstract_of(&mut self, fmt: &str, suffix: &str) -> usize {
        if let Some(i) = self.abstracts.iter().position(|(f, s)| f == fmt && s == suffix) {
            return i;
        }
        self.abstracts.push((fmt.into(), suffix.into()));
        self.abstracts.len() - 1
    }
    fn new_num(&mut self, abs: usize, start: u32) -> usize {
        self.nums.push((abs, start));
        self.nums.len()
    }
}

/// Marcador numérico: (formato Word, valor, sufixo/forma).
fn parse_marker(m: &str) -> Option<(&'static str, u32, String)> {
    let t = m.trim();
    let (pre, rest) = if let Some(r) = t.strip_prefix('(') { ("(", r) } else { ("", t) };
    let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
    let (core, suf) = rest.split_at(end);
    if core.is_empty() || suf.chars().count() > 2 {
        return None;
    }
    let shape = format!("{pre}%1{suf}");
    if let Ok(v) = core.parse::<u32>() {
        return Some(("decimal", v, shape));
    }
    let roman = |s: &str| -> Option<u32> {
        let mut total = 0i32;
        let mut prev = 0;
        for c in s.chars().rev() {
            let v = match c.to_ascii_lowercase() {
                'i' => 1,
                'v' => 5,
                'x' => 10,
                'l' => 50,
                'c' => 100,
                _ => return None,
            };
            if v < prev {
                total -= v;
            } else {
                total += v;
                prev = v;
            }
        }
        (total > 0).then_some(total as u32)
    };
    if core.chars().count() == 1 && core.chars().all(|c| c.is_ascii_alphabetic()) && !matches!(core, "i" | "I" | "v" | "V" | "x" | "X") {
        let c = core.chars().next().unwrap();
        let v = (c.to_ascii_lowercase() as u32) - ('a' as u32) + 1;
        return Some((if c.is_lowercase() { "lowerLetter" } else { "upperLetter" }, v, shape));
    }
    if let Some(v) = roman(core) {
        return Some((if core.chars().all(|c| c.is_lowercase()) { "lowerRoman" } else { "upperRoman" }, v, shape));
    }
    None
}

#[derive(Default, Clone)]
struct PPr {
    style: Option<String>,
    align: Option<&'static str>,
    left: f32,
    right: f32,
    first: f32,
    before: f32,
    after: f32,
    line: Option<(f32, &'static str)>,
    page_break: bool,
    num: Option<(usize, usize)>,
    bottom_border: Option<(u32, u32, f32)>,
    bidi: bool,
    mark_size: Option<f32>,
    sect: Option<String>,
    keep_next: bool,
    /// Formatação da marca de parágrafo (usada pelo número/marcador da lista).
    mark_rpr: Option<String>,
}

impl PPr {
    fn xml(&self) -> String {
        let mut s = String::from("<w:pPr>");
        if let Some(st) = &self.style {
            let _ = write!(s, "<w:pStyle w:val=\"{st}\"/>");
        }
        if self.keep_next {
            s.push_str("<w:keepNext/>");
        }
        if self.page_break {
            s.push_str("<w:pageBreakBefore/>");
        }
        if let Some((id, lvl)) = self.num {
            let _ = write!(s, "<w:numPr><w:ilvl w:val=\"{lvl}\"/><w:numId w:val=\"{id}\"/></w:numPr>");
        }
        if let Some((sz, c, sp)) = self.bottom_border {
            let _ = write!(s, "<w:pBdr><w:bottom w:val=\"single\" w:sz=\"{sz}\" w:space=\"{}\" w:color=\"{c:06X}\"/></w:pBdr>", sp.round().clamp(0.0, 31.0) as i32);
        }
        if self.bidi {
            s.push_str("<w:bidi/>");
        }
        let _ = write!(s, "<w:spacing w:before=\"{}\" w:after=\"{}\"", tw(self.before.max(0.0)), tw(self.after.max(0.0)));
        if let Some((l, rule)) = self.line {
            let _ = write!(s, " w:line=\"{}\" w:lineRule=\"{rule}\"", if rule == "auto" { (l * 240.0).round() as i64 } else { tw(l) });
        }
        s.push_str("/>");
        if self.left.abs() > 0.05 || self.right.abs() > 0.05 || self.first.abs() > 0.05 {
            let _ = write!(s, "<w:ind w:left=\"{}\" w:right=\"{}\"", tw(self.left), tw(self.right));
            if self.first >= 0.0 {
                let _ = write!(s, " w:firstLine=\"{}\"", tw(self.first));
            } else {
                let _ = write!(s, " w:hanging=\"{}\"", tw(-self.first));
            }
            s.push_str("/>");
        }
        if let Some(a) = self.align {
            let _ = write!(s, "<w:jc w:val=\"{a}\"/>");
        }
        if let Some(m) = self.mark_size {
            let _ = write!(s, "<w:rPr><w:sz w:val=\"{}\"/><w:szCs w:val=\"{}\"/></w:rPr>", (m * 2.0).round() as i32, (m * 2.0).round() as i32);
        } else if let Some(r) = &self.mark_rpr {
            let _ = write!(s, "<w:rPr>{r}</w:rPr>");
        }
        if let Some(sect) = &self.sect {
            s.push_str(sect);
        }
        s.push_str("</w:pPr>");
        s
    }
}

/// Parágrafo montado (o espaço depois ainda pode mudar).
struct WP {
    ppr: PPr,
    body: String,
}

enum Out {
    P(WP),
    Raw(String),
}

struct Writer<'a> {
    /// Modo de compatibilidade do Word (14 ou 15).
    compat: u32,
    pages: &'a [PageModel],
    media: &'a [Media],
    body_font: String,
    body_size: f32,
    num: Num,
    rels: Vec<(String, String, bool)>, // (alvo, tipo, externo)
    link_rel: HashMap<String, String>,
    used_media: BTreeMap<usize, String>,
    targets: BTreeSet<usize>,
    bookmark: usize,
    docpr: usize,
    page: usize,
    /// Listas abertas: (formato, sufixo, nível, próximo valor) -> numId
    lists: Vec<(String, String, usize, u32, usize)>,
    bullet_num: Option<usize>,
    /// Posição do marcador do nível 0 na lista em curso.
    list_base: f32,
    stats: (usize, usize, usize),
}

impl Writer<'_> {
    fn rel(&mut self, target: &str, kind: &str, external: bool) -> String {
        self.rels.push((target.to_string(), kind.to_string(), external));
        format!("rId{}", self.rels.len() + 10)
    }

    fn media_rel(&mut self, m: usize) -> String {
        if let Some(r) = self.used_media.get(&m) {
            return r.clone();
        }
        let name = format!("media/imagem{}.{}", m + 1, self.media[m].ext);
        let r = self.rel(&name, "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image", false);
        self.used_media.insert(m, r.clone());
        r
    }

    fn graphic(&mut self, media: usize, w: f32, h: f32) -> String {
        let rid = self.media_rel(media);
        self.docpr += 1;
        format!(
            "<a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"Imagem {id}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rid}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>",
            id = self.docpr,
            cx = emu(w),
            cy = emu(h)
        )
    }

    fn inline_pic(&mut self, media: usize, w: f32, h: f32) -> String {
        let g = self.graphic(media, w, h);
        format!(
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{}\" cy=\"{}\"/><wp:docPr id=\"{}\" name=\"Imagem {}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>{g}</wp:inline></w:drawing></w:r>",
            emu(w),
            emu(h),
            self.docpr,
            self.docpr
        )
    }

    fn anchor_pic(&mut self, p: &Pic, z: usize) -> String {
        let g = self.graphic(p.media, p.rect.w(), p.rect.h());
        format!(
            "<w:r><w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"{z}\" behindDoc=\"1\" locked=\"0\" layoutInCell=\"0\" allowOverlap=\"1\"><wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionV><wp:extent cx=\"{}\" cy=\"{}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/><wp:docPr id=\"{}\" name=\"Imagem {}\"/><wp:cNvGraphicFramePr/>{g}</wp:anchor></w:drawing></w:r>",
            emu(p.rect.x0),
            emu(p.rect.y0),
            emu(p.rect.w()),
            emu(p.rect.h()),
            self.docpr,
            self.docpr
        )
    }

    /// Caixa de texto ancorada na página (campo de formulário).
    fn field_box(&mut self, b: &FieldBox, z: usize) -> String {
        self.docpr += 1;
        let fill = match b.fill {
            Some(c) => format!("<a:solidFill><a:srgbClr val=\"{c:06X}\"/></a:solidFill>"),
            None => "<a:noFill/>".into(),
        };
        let line = match b.border {
            Some(c) => format!("<a:ln w=\"9525\"><a:solidFill><a:srgbClr val=\"{c:06X}\"/></a:solidFill></a:ln>"),
            None => "<a:ln><a:noFill/></a:ln>".into(),
        };
        let hs = (b.size * 2.0).round() as i32;
        let font = xml_escape(&self.body_font);
        let run = if b.text.is_empty() {
            String::new()
        } else {
            format!("<w:r><w:rPr><w:rFonts w:ascii=\"{font}\" w:hAnsi=\"{font}\" w:cs=\"{font}\"/><w:sz w:val=\"{hs}\"/><w:szCs w:val=\"{hs}\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>", xml_escape(&b.text))
        };
        let (cx, cy) = (emu(b.rect.w()), emu(b.rect.h()));
        format!(
            "<w:r><w:drawing><wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"{z}\" behindDoc=\"0\" locked=\"0\" layoutInCell=\"0\" allowOverlap=\"1\"><wp:simplePos x=\"0\" y=\"0\"/><wp:positionH relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionH><wp:positionV relativeFrom=\"page\"><wp:posOffset>{}</wp:posOffset></wp:positionV><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:wrapNone/><wp:docPr id=\"{d}\" name=\"Campo {d}\"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\"><wps:wsp><wps:cNvSpPr txBox=\"1\"/><wps:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>{fill}{line}</wps:spPr><wps:txbx><w:txbxContent><w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>{jc}</w:pPr>{run}</w:p></w:txbxContent></wps:txbx><wps:bodyPr rot=\"0\" vert=\"horz\" wrap=\"square\" lIns=\"25400\" tIns=\"0\" rIns=\"25400\" bIns=\"0\" anchor=\"ctr\" anchorCtr=\"0\"><a:noAutofit/></wps:bodyPr></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>",
            emu(b.rect.x0),
            emu(b.rect.y0),
            d = self.docpr,
            jc = if b.center { "<w:jc w:val=\"center\"/>" } else { "" }
        )
    }

    fn run_xml(&self, r: &Run, out: &mut String, rtl: bool) {
        let mut rpr = String::new();
        let (f, weight_in_name) = word_family(r);
        let cjk = r.text.chars().any(|c| matches!(c as u32, 0x3000..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF));
        if f != self.body_font || cjk {
            let fx = xml_escape(&f);
            let _ = write!(rpr, "<w:rFonts w:ascii=\"{fx}\" w:hAnsi=\"{fx}\" w:cs=\"{fx}\" w:eastAsia=\"{fx}\"{}/>", if cjk { " w:hint=\"eastAsia\"" } else { "" });
        }
        if r.bold && !weight_in_name {
            rpr.push_str("<w:b/><w:bCs/>");
        }
        if r.italic {
            rpr.push_str("<w:i/><w:iCs/>");
        }
        if r.color != 0 {
            let _ = write!(rpr, "<w:color w:val=\"{:06X}\"/>", r.color & 0xFFFFFF);
        }
        let hs = (r.size * 2.0).round().max(2.0) as i32;
        if (r.size - self.body_size).abs() > 0.24 {
            let _ = write!(rpr, "<w:sz w:val=\"{hs}\"/><w:szCs w:val=\"{hs}\"/>");
        }
        if r.underline {
            rpr.push_str("<w:u w:val=\"single\"/>");
        }
        if rtl {
            rpr.push_str("<w:rtl/>");
        }
        let rpr = if rpr.is_empty() { String::new() } else { format!("<w:rPr>{rpr}</w:rPr>") };
        // texto com quebras forçadas
        let mut first = true;
        for part in r.text.split('\n') {
            if !first {
                let _ = write!(out, "<w:r>{rpr}<w:br/></w:r>");
            }
            first = false;
            if part.is_empty() {
                continue;
            }
            let _ = write!(out, "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>", xml_escape(&clean_text(part)));
        }
    }

    fn runs_xml(&mut self, p: &Para, links: &[Annot]) -> String {
        let mut out = String::new();
        let mut i = 0;
        let runs = &p.runs;
        while i < runs.len() {
            let link = runs[i].link.clone();
            let mut j = i + 1;
            while j < runs.len() && runs[j].link == link {
                j += 1;
            }
            let target = link.as_deref().and_then(|l| l.strip_prefix('a')).and_then(|k| k.parse::<usize>().ok()).and_then(|k| links.get(k)).map(|a| a.target.clone());
            let mut inner = String::new();
            for r in &runs[i..j] {
                self.run_xml(r, &mut inner, p.rtl);
            }
            match target {
                Some(t) if t.starts_with("U:") => {
                    let url = &t[2..];
                    if let Some(u) = super::doc::safe_url(url) {
                        let rid = match self.link_rel.get(&u) {
                            Some(r) => r.clone(),
                            None => {
                                let r = self.rel(&u, "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink", true);
                                self.link_rel.insert(u.clone(), r.clone());
                                r
                            }
                        };
                        let _ = write!(out, "<w:hyperlink r:id=\"{rid}\" w:history=\"1\">{inner}</w:hyperlink>");
                    } else {
                        out.push_str(&inner);
                    }
                }
                Some(t) if t.starts_with("P:") => match t[2..].parse::<usize>() {
                    Ok(pg) if pg < self.pages.len() => {
                        let _ = write!(out, "<w:hyperlink w:anchor=\"_pagina{}\" w:history=\"1\">{inner}</w:hyperlink>", pg + 1);
                    }
                    _ => out.push_str(&inner),
                },
                _ => out.push_str(&inner),
            }
            i = j;
        }
        out
    }

    /// Parágrafo de texto no fluxo [left, right].
    fn para(&mut self, p: &Para, left: f32, right: f32, links: &[Annot]) -> WP {
        let mut ppr = PPr { line: Some((p.pitch.max(1.0), "exact")), bidi: p.rtl, ..Default::default() };
        if p.heading > 0 {
            ppr.style = Some(format!("Titulo{}", p.heading));
            self.stats.2 += 1;
        }
        let x0 = p.lines.iter().map(|l| l.x0).fold(f32::MAX, f32::min);
        let x1 = p.lines.iter().map(|l| l.x1).fold(f32::MIN, f32::max);
        let first_x = p.lines[0].x0;
        let rest_x = if p.lines.len() > 1 { p.lines[1..].iter().map(|l| l.x0).fold(f32::MAX, f32::min) } else { first_x };
        let multi = p.lines.len() > 1;
        let mut runs_prefix: Option<String> = None;
        match p.align {
            Align::Center => {
                let c = (x0 + x1) / 2.0 - (left + right) / 2.0;
                ppr.align = Some("center");
                if multi {
                    // folga: a linha mais longa cabia com sobra no original
                    let half = (x1 - x0) / 2.0 + p.size * 0.3;
                    let m = ((left + right) / 2.0 + c - half - left).max(0.0);
                    ppr.left = m;
                    ppr.right = (right - ((left + right) / 2.0 + c + half)).max(0.0);
                } else if c.abs() > 3.0 {
                    if c > 0.0 {
                        ppr.left = 2.0 * c;
                    } else {
                        ppr.right = -2.0 * c;
                    }
                }
            }
            Align::Right => {
                ppr.align = Some(if p.rtl { "left" } else { "right" });
                ppr.right = (right - x1).max(0.0);
                if multi {
                    ppr.left = (x0 - left - p.size * 0.6).max(0.0);
                }
            }
            a => {
                // justificado de verdade: as linhas cheias (menos a última e as
                // quebradas à mão) terminam todas no mesmo x
                let a = if a == Align::Justify && !justified(p) { Align::Left } else { a };
                if a == Align::Justify && multi {
                    ppr.align = Some("both");
                }
                if p.rtl {
                    ppr.align = Some("right");
                }
                ppr.left = (rest_x - left).max(0.0);
                ppr.first = first_x - rest_x;
                if !multi {
                    ppr.left = (first_x - left).max(0.0);
                    ppr.first = 0.0;
                }
                if multi && a == Align::Justify {
                    // margem direita: as linhas cheias chegam até onde o texto quebra
                    let full = p.lines[..p.lines.len() - 1].iter().map(|l| l.x1).fold(f32::MIN, f32::max);
                    let gap = right - full;
                    if gap > 1.6 {
                        ppr.right = gap;
                    }
                } else if multi && p.rtl {
                    // da direita para a esquerda: a bandeira fica à esquerda
                    ppr.left = (ppr.left - p.size * 0.6).max(0.0);
                } else if multi {
                    // texto em bandeira: a largura original fica entre o fim da
                    // linha mais longa e o ponto em que a 1ª palavra da linha
                    // seguinte teria cabido; usa o meio desse intervalo
                    let edge = ragged_edge(p);
                    if edge < right - 0.5 {
                        ppr.right = right - edge;
                    }
                }
            }
        }
        if p.list == 0 && p.heading > 0 {
            self.list_base = f32::MAX;
        }
        // parágrafo da direita para a esquerda: os recuos são lógicos (início =
        // lado direito), então os lados físicos trocam
        if p.rtl && p.list == 0 {
            std::mem::swap(&mut ppr.left, &mut ppr.right);
        }
        // listas
        if p.list > 0 {
            let text_x = if p.tx > 0.0 { p.tx } else { rest_x };
            let mark_x = if p.mx > 0.0 { p.mx } else { first_x };
            // nível relativo ao marcador mais à esquerda da lista em curso
            if self.list_base == f32::MAX || mark_x < self.list_base - 2.0 {
                self.list_base = mark_x;
            }
            let lvl = (((mark_x - self.list_base) / 18.0).round().max(0.0) as usize).min(8);
            let numbered = if p.list == 2 && p.heading == 0 { parse_marker(&p.marker) } else { None };
            let id = if p.list == 1 {
                *self.bullet_num.get_or_insert_with(|| {
                    let a = self.num.abstract_of("bullet", "");
                    self.num.new_num(a, 1)
                })
            } else if let Some((fmt, v, shape)) = &numbered {
                // continua uma lista aberta com o mesmo formato, nível e valor seguinte
                if let Some(k) = self.lists.iter().position(|l| l.0 == *fmt && l.1 == *shape && l.2 == lvl && l.3 == *v) {
                    self.lists[k].3 += 1;
                    self.lists[k].4
                } else {
                    let a = self.num.abstract_of(fmt, shape);
                    let id = self.num.new_num(a, *v);
                    self.lists.retain(|l| !(l.0 == *fmt && l.1 == *shape && l.2 == lvl));
                    self.lists.push((fmt.to_string(), shape.clone(), lvl, v + 1, id));
                    id
                }
            } else {
                0
            };
            if id > 0 {
                ppr.num = Some((id, lvl));
                if let Some(r0) = p.runs.iter().find(|r| !r.text.trim().is_empty()) {
                    let mut x = String::new();
                    let mut r = r0.clone();
                    r.text = "x".into();
                    r.underline = false;
                    self.run_xml(&r, &mut x, false);
                    ppr.mark_rpr = x.split("<w:rPr>").nth(1).and_then(|t| t.split("</w:rPr>").next()).map(|t| t.to_string());
                }
                ppr.left = (text_x - left).max(0.0);
                ppr.first = -(text_x - mark_x).max(0.0);
                if p.heading == 0 {
                    self.stats.1 += 1;
                }
            } else {
                runs_prefix = Some(format!("{} ", p.marker));
                ppr.left = (mark_x - left).max(0.0);
                ppr.first = 0.0;
            }
        }
        let mut body = String::new();
        if let Some(pre) = runs_prefix {
            if let Some(r0) = p.runs.first() {
                let mut r = r0.clone();
                r.text = pre;
                r.link = None;
                r.underline = false;
                self.run_xml(&r, &mut body, p.rtl);
            }
        }
        body += &self.runs_xml(p, links);
        self.stats.0 += 1;
        WP { ppr, body }
    }

    /// Escreve um fluxo (lista de segmentos) entre `left` e `right`, a partir
    /// de `cursor` (topo disponível, em pontos da página).
    fn flow(&mut self, segs: &[Seg], items: &[Item], left: f32, right: f32, mut cursor: f32, links: &[Annot], out: &mut Vec<Out>) -> f32 {
        for s in segs {
            match s {
                Seg::One(i) => match &items[*i] {
                    Item::Para(p) => {
                        let mut wp = self.para(p, left, right, links);
                        wp.ppr.before = p.top() - cursor;
                        if wp.ppr.before < 0.0 {
                            wp.ppr.before = 0.0;
                        }
                        cursor = p.bottom().max(cursor);
                        out.push(Out::P(wp));
                    }
                    Item::Table(t) => {
                        let gap = t.rect.y0 - cursor;
                        self.gap(gap, out);
                        let x = self.table(t, left, right, links);
                        out.push(Out::Raw(x));
                        cursor = t.rect.y1.max(cursor);
                    }
                    Item::Pic(pic) => {
                        let m = &self.media[pic.media];
                        let _ = m;
                        let mut ppr = PPr { line: Some((1.0, "auto")), mark_size: Some(1.0), ..Default::default() };
                        let c = (pic.rect.x0 + pic.rect.x1) / 2.0 - (left + right) / 2.0;
                        if c.abs() < 4.0 && pic.rect.w() < (right - left) * 0.95 {
                            ppr.align = Some("center");
                        } else if (right - pic.rect.x1).abs() < 4.0 && pic.rect.x0 > left + 20.0 {
                            ppr.align = Some("right");
                        } else {
                            ppr.left = (pic.rect.x0 - left).max(0.0);
                        }
                        ppr.before = (pic.rect.y0 - cursor).max(0.0);
                        let body = self.inline_pic(pic.media, pic.rect.w(), pic.rect.h());
                        out.push(Out::P(WP { ppr, body }));
                        cursor = (pic.rect.y1 + 0.3).max(cursor);
                    }
                    Item::Rule(r) => {
                        let sz = ((r.thick * 8.0).round() as u32).clamp(2, 48);
                        // junta ao parágrafo anterior se estiver logo acima
                        if let Some(Out::P(prev)) = out.last_mut() {
                            let gap = r.rect.y0 - cursor;
                            if (0.0..8.0).contains(&gap) && prev.ppr.bottom_border.is_none() && prev.ppr.num.is_none() {
                                prev.ppr.bottom_border = Some((sz, r.color, gap));
                                cursor = r.rect.y0 + r.thick;
                                continue;
                            }
                        }
                        let ppr = PPr {
                            line: Some((1.0, "exact")),
                            mark_size: Some(1.0),
                            before: (r.rect.y0 - 1.0 - cursor).max(0.0),
                            left: (r.rect.x0 - left).max(0.0),
                            right: (right - r.rect.x1).max(0.0),
                            bottom_border: Some((sz, r.color, 0.0)),
                            ..Default::default()
                        };
                        out.push(Out::P(WP { ppr, body: String::new() }));
                        cursor = r.rect.y0 + r.thick;
                    }
                },
                Seg::Grid { xs, rows } => {
                    let top = rows.first().map(|r| r.0).unwrap_or(cursor);
                    self.gap(top - cursor, out);
                    // a última coluna vai até a margem: a borda medida é o fim
                    // da linha mais longa, e texto não justificado precisa de folga
                    let mut xs = xs.clone();
                    if let Some(l) = xs.last_mut() {
                        if *l < right {
                            *l = right;
                        }
                    }
                    let x = self.grid(&xs, rows, items, left, links);
                    out.push(Out::Raw(x));
                    cursor = rows.last().map(|r| r.1).unwrap_or(cursor).max(cursor);
                }
            }
        }
        cursor
    }

    /// Espaço vertical antes de uma tabela: no parágrafo anterior ou num
    /// parágrafo vazio (duas tabelas seguidas também precisam dele).
    fn gap(&mut self, gap: f32, out: &mut Vec<Out>) {
        match out.last_mut() {
            Some(Out::P(prev)) if prev.ppr.sect.is_none() => {
                prev.ppr.after += gap.max(0.0);
            }
            _ => {
                let g = gap.max(1.0);
                out.push(Out::P(WP { ppr: PPr { line: Some((g, "exact")), mark_size: Some(1.0), ..Default::default() }, body: String::new() }));
            }
        }
    }

    fn border_xml(tag: &str, b: Option<(u32, u32)>) -> String {
        match b {
            Some((sz, c)) => format!("<w:{tag} w:val=\"single\" w:sz=\"{sz}\" w:space=\"0\" w:color=\"{c:06X}\"/>"),
            None => format!("<w:{tag} w:val=\"nil\"/>"),
        }
    }

    fn table(&mut self, t: &Table, left: f32, _right: f32, links: &[Annot]) -> String {
        let local = &t.paras;
        let cols = t.xs.len() - 1;
        let rows = t.ys.len() - 1;
        let total = t.xs[cols] - t.xs[0];
        let mut s = String::from("<w:tbl><w:tblPr>");
        let _ = write!(
            s,
            "<w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblInd w:w=\"{}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"{p}\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"{p}\" w:type=\"dxa\"/></w:tblCellMar><w:tblLook w:val=\"0000\"/></w:tblPr><w:tblGrid>",
            tw(total),
            // até o modo 14 o recuo da tabela conta até o texto da 1ª célula
            tw(t.xs[0] - left + if self.compat < 15 { t.pad } else { 0.0 }),
            p = tw(t.pad)
        );
        for c in 0..cols {
            let _ = write!(s, "<w:gridCol w:w=\"{}\"/>", tw(t.xs[c + 1] - t.xs[c]));
        }
        s.push_str("</w:tblGrid>");
        // célula que começa em (r, c)
        let at: HashMap<(usize, usize), usize> = t.cells.iter().enumerate().map(|(k, c)| ((c.r0, c.c0), k)).collect();
        for r in 0..rows {
            let _ = write!(s, "<w:tr><w:trPr><w:trHeight w:val=\"{}\" w:hRule=\"atLeast\"/>{}</w:trPr>", tw(t.ys[r + 1] - t.ys[r]), if r < t.header_rows { "<w:tblHeader/>" } else { "" });
            let mut c = 0;
            while c < cols {
                // célula mesclada de cima (continuação)
                let k = at.get(&(r, c)).copied().or_else(|| t.cells.iter().position(|x| x.r0 < r && x.r1 >= r && x.c0 == c));
                let Some(k) = k else {
                    c += 1;
                    continue;
                };
                let cell = &t.cells[k];
                let span = cell.c1 - cell.c0 + 1;
                let w = t.xs[cell.c1 + 1] - t.xs[cell.c0];
                let _ = write!(s, "<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>", tw(w));
                if span > 1 {
                    let _ = write!(s, "<w:gridSpan w:val=\"{span}\"/>");
                }
                let cont = cell.r0 < r;
                if cell.r1 > cell.r0 {
                    s.push_str(if cont { "<w:vMerge/>" } else { "<w:vMerge w:val=\"restart\"/>" });
                }
                s.push_str("<w:tcBorders>");
                s += &Self::border_xml("top", cell.borders.top);
                s += &Self::border_xml("left", cell.borders.left);
                s += &Self::border_xml("bottom", cell.borders.bottom);
                s += &Self::border_xml("right", cell.borders.right);
                s.push_str("</w:tcBorders>");
                if let Some(f) = cell.fill {
                    let _ = write!(s, "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{f:06X}\"/>");
                }
                s.push_str("</w:tcPr>");
                if cont || cell.items.is_empty() {
                    s.push_str("<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/><w:rPr><w:sz w:val=\"2\"/></w:rPr></w:pPr></w:p>");
                } else {
                    let items: Vec<Item> = cell.items.iter().filter_map(|&i| local.get(i).cloned().map(Item::Para)).collect();
                    let ids: Vec<usize> = (0..items.len()).collect();
                    let segs: Vec<Seg> = ids.into_iter().map(Seg::One).collect();
                    let mut outs = Vec::new();
                    let (x0, x1) = (t.xs[cell.c0] + t.pad, t.xs[cell.c1 + 1] - t.pad);
                    self.flow(&segs, &items, x0, x1, t.ys[cell.r0], links, &mut outs);
                    s += &render_outs(outs);
                }
                s.push_str("</w:tc>");
                c += span;
            }
            s.push_str("</w:tr>");
        }
        s.push_str("</w:tbl>");
        s
    }

    /// Tabela de leiaute (colunas lado a lado, sem bordas).
    fn grid(&mut self, xs: &[f32], rows: &[(f32, f32, Vec<Vec<Seg>>)], items: &[Item], left: f32, links: &[Annot]) -> String {
        let cols = xs.len() - 1;
        let mut s = String::from("<w:tbl><w:tblPr>");
        let _ = write!(
            s,
            "<w:tblW w:w=\"{}\" w:type=\"dxa\"/><w:tblInd w:w=\"{}\" w:type=\"dxa\"/><w:tblBorders><w:top w:val=\"nil\"/><w:left w:val=\"nil\"/><w:bottom w:val=\"nil\"/><w:right w:val=\"nil\"/><w:insideH w:val=\"nil\"/><w:insideV w:val=\"nil\"/></w:tblBorders><w:tblLayout w:type=\"fixed\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"0\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"0\" w:type=\"dxa\"/></w:tblCellMar><w:tblLook w:val=\"0000\"/></w:tblPr><w:tblGrid>",
            tw(xs[cols] - xs[0]),
            tw(xs[0] - left)
        );
        for c in 0..cols {
            let _ = write!(s, "<w:gridCol w:w=\"{}\"/>", tw(xs[c + 1] - xs[c]));
        }
        s.push_str("</w:tblGrid>");
        for (ri, (top, bottom, cells)) in rows.iter().enumerate() {
            let next_top = rows.get(ri + 1).map(|r| r.0).unwrap_or(*bottom);
            let h = (next_top - top).max(bottom - top).max(1.0);
            let _ = write!(s, "<w:tr><w:trPr><w:trHeight w:val=\"{}\" w:hRule=\"atLeast\"/><w:cantSplit/></w:trPr>", tw(if ri + 1 < rows.len() { next_top - top } else { h }));
            for c in 0..cols {
                let _ = write!(s, "<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/></w:tcPr>", tw(xs[c + 1] - xs[c]));
                let mut outs = Vec::new();
                if let Some(f) = cells.get(c) {
                    self.flow(f, items, xs[c], xs[c + 1], *top, links, &mut outs);
                }
                if outs.iter().all(|o| matches!(o, Out::Raw(_))) {
                    outs.push(Out::P(WP { ppr: PPr { line: Some((1.0, "exact")), mark_size: Some(1.0), ..Default::default() }, body: String::new() }));
                }
                s += &render_outs(outs);
                s.push_str("</w:tc>");
            }
            s.push_str("</w:tr>");
        }
        s.push_str("</w:tbl>");
        s
    }
}

/// Junta o que foi montado. Uma célula/documento não pode terminar em tabela.
fn render_outs(outs: Vec<Out>) -> String {
    let mut s = String::new();
    let ends_table = matches!(outs.last(), Some(Out::Raw(_)));
    for o in outs {
        match o {
            Out::P(p) => {
                let _ = write!(s, "<w:p>{}{}</w:p>", p.ppr.xml(), p.body);
            }
            Out::Raw(r) => s.push_str(&r),
        }
    }
    if ends_table {
        s.push_str("<w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\" w:line=\"20\" w:lineRule=\"exact\"/><w:rPr><w:sz w:val=\"2\"/></w:rPr></w:pPr></w:p>");
    }
    s
}

fn clean_text(t: &str) -> String {
    t.chars().filter(|c| !matches!(*c as u32, 0..=8 | 11 | 12 | 14..=31 | 0xFFFE | 0xFFFF)).collect()
}

fn header_xml(w: &mut Writer, paras: &[Para], page_w: f32, left: f32, right: f32, page_index: usize, footer: bool) -> String {
    let tag = if footer { "ftr" } else { "hdr" };
    let mut s = format!("<w:{tag} {NS}>");
    let mut ps: Vec<&Para> = paras.iter().collect();
    ps.sort_by(|a, b| a.rect.y0.total_cmp(&b.rect.y0));
    let mut cursor = ps.first().map(|p| p.top()).unwrap_or(0.0);
    let _ = page_w;
    for p in ps {
        let mut wp = w.para(p, left, right, &[]);
        wp.ppr.before = (p.top() - cursor).max(0.0);
        wp.ppr.style = None;
        cursor = p.bottom();
        // número da página vira campo
        let t = p.text();
        let num = (page_index + 1).to_string();
        if is_page_number(&t) && t.contains(&num) {
            let r0 = p.runs.iter().find(|r| !r.text.trim().is_empty()).cloned();
            if let Some(r0) = r0 {
                let mut body = String::new();
                let (pre, post) = t.split_once(&num).unwrap_or((&t, ""));
                let mut r = r0.clone();
                r.link = None;
                if !pre.is_empty() {
                    r.text = pre.to_string();
                    w.run_xml(&r, &mut body, false);
                }
                let mut rf = String::new();
                r.text = "1".into();
                w.run_xml(&r, &mut rf, false);
                let rpr = rf.split("<w:t").next().unwrap_or("<w:r>").trim_start_matches("<w:r>").to_string();
                let _ = write!(body, "<w:r>{rpr}<w:fldChar w:fldCharType=\"begin\"/></w:r><w:r>{rpr}<w:instrText xml:space=\"preserve\"> PAGE </w:instrText></w:r><w:r>{rpr}<w:fldChar w:fldCharType=\"separate\"/></w:r><w:r>{rpr}<w:t>{num}</w:t></w:r><w:r>{rpr}<w:fldChar w:fldCharType=\"end\"/></w:r>");
                if !post.is_empty() {
                    r.text = post.to_string();
                    w.run_xml(&r, &mut body, false);
                }
                wp.body = body;
            }
        }
        let _ = write!(s, "<w:p>{}{}</w:p>", wp.ppr.xml(), wp.body);
    }
    if paras.is_empty() {
        s.push_str("<w:p/>");
    }
    let _ = write!(s, "</w:{tag}>");
    s
}

const NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\" xmlns:wps=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\"";

struct Section {
    first: usize,
    last: usize,
    w: f32,
    h: f32,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    header_top: f32,
    footer_bottom: f32,
}

/// As caixas dos glifos passam meio ponto da margem real (a tinta do
/// "T" ou do "J" sai um pouco do avanço); uma margem medida perto de um
/// valor usual (múltiplos de 0,25 cm ou de 1/4 pol.) volta para ele, assim
/// a largura útil fica igual à do documento original e o texto justificado
/// quebra nas mesmas palavras.
fn snap_margin(m: f32) -> f32 {
    if m < 9.0 {
        return m;
    }
    let cm = 72.0 / 2.54;
    let mut best = m;
    let mut dist = 1.6f32;
    for step in [cm * 0.25, 18.0] {
        let c = (m / step).round() * step;
        let d = (c - m).abs();
        // nunca estreita a área útil mais que a sobra da tinta dos glifos
        if c > m + 0.6 {
            continue;
        }
        if d < dist {
            dist = d;
            best = c;
        }
    }
    best
}

fn sections(pages: &[PageModel]) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        match out.last_mut() {
            Some(s) if (s.w - p.w).abs() < 1.0 && (s.h - p.h).abs() < 1.0 => s.last = i,
            _ => out.push(Section { first: i, last: i, w: p.w, h: p.h, left: 0.0, right: 0.0, top: 0.0, bottom: 0.0, header_top: 0.0, footer_bottom: 0.0 }),
        }
    }
    for s in out.iter_mut() {
        let mut lefts: Vec<f32> = Vec::new();
        let mut rights: Vec<f32> = Vec::new();
        let mut tops: Vec<f32> = Vec::new();
        let mut bottoms: Vec<f32> = Vec::new();
        let mut htop = f32::MAX;
        let mut fbot = f32::MAX;
        for p in &pages[s.first..=s.last] {
            for it in &p.items {
                let r = it.rect();
                let l = match it {
                    Item::Para(q) => q.left(),
                    _ => r.x0,
                };
                lefts.push(l);
                rights.push(r.x1);
            }
            if let Some(t) = p.items.iter().map(|i| i.top()).reduce(f32::min) {
                // página que começa com tabela precisa de 1 pt de parágrafo antes
                let first_tab = p.items.iter().min_by(|a, b| a.top().total_cmp(&b.top())).is_some_and(|i| matches!(i, Item::Table(_)));
                tops.push(if first_tab { t - 0.05 } else { t });
            }
            if let Some(b) = p.items.iter().map(|i| i.bottom()).reduce(f32::max) {
                bottoms.push(p.h - b);
            }
            for q in &p.header {
                htop = htop.min(q.top());
                lefts.push(q.left());
                rights.push(q.rect.x1);
            }
            for q in &p.footer {
                fbot = fbot.min(p.h - q.bottom());
                lefts.push(q.left());
                rights.push(q.rect.x1);
            }
        }
        lefts.sort_by(|a, b| a.total_cmp(b));
        rights.sort_by(|a, b| a.total_cmp(b));
        // margens: a menor esquerda/maior direita (ignora o que sangra para fora)
        let l = lefts.iter().copied().find(|x| *x >= 0.0).unwrap_or(72.0);
        let r = rights.iter().rev().copied().find(|x| *x <= s.w).unwrap_or(s.w - 72.0);
        s.left = snap_margin(l.clamp(0.0, s.w * 0.4));
        let mr = (s.w - r).clamp(0.0, s.w * 0.4);
        // fim das linhas justificadas (a borda real da área de texto)
        let just = pages[s.first..=s.last]
            .iter()
            .flat_map(|p| p.items.iter())
            .filter_map(|it| match it {
                Item::Para(q) if q.align == Align::Justify && q.lines.len() > 2 && justified(q) => Some(q.lines[..q.lines.len() - 1].iter().map(|l| l.x1).fold(f32::MIN, f32::max)),
                _ => None,
            })
            .fold(f32::MIN, f32::max);
        let jr = s.w - just;
        // margens simétricas são o caso comum: se a direita medida está perto
        // da esquerda, usa a mesma (não estreita a área útil por engano). Sem
        // texto justificado até a borda, o texto em bandeira não alcança a
        // margem: também fica simétrica (cada parágrafo ganha recuo próprio)
        s.right = if (mr - s.left).abs() < 1.6 && s.left >= 9.0 && s.left <= mr + 0.6 {
            s.left
        } else if just > 0.0 && (jr - mr).abs() < 2.0 {
            snap_margin(mr)
        } else if mr > s.left && s.left >= 9.0 {
            s.left
        } else {
            snap_margin(mr)
        };
        if s.w - s.left - s.right < 72.0 {
            s.left = 36.0;
            s.right = 36.0;
        }
        s.top = tops.iter().copied().fold(f32::MAX, f32::min).clamp(0.0, s.h * 0.4);
        if s.top == f32::MAX || tops.is_empty() {
            s.top = 72.0;
        }

        // folga embaixo: o Word não deve empurrar o fim da página para a próxima
        let b = bottoms.iter().copied().fold(f32::MAX, f32::min);
        s.bottom = if b == f32::MAX { 36.0 } else { (b * 0.5).clamp(6.0, 72.0).floor() };
        s.header_top = if htop == f32::MAX { 36.0 } else { htop.max(0.0).floor() };
        s.footer_bottom = if fbot == f32::MAX { 18.0 } else { fbot.max(0.0).floor() };
        if s.header_top >= s.top {
            s.header_top = (s.top - 1.0).max(0.0);
        }
    }
    out
}

fn write_docx(pages: &[PageModel], media: &[Media], body: (String, f32), compat: u32, report: &mut Report) -> Result<Vec<u8>> {
    let mut w = Writer {
        compat,
        pages,
        media,
        body_font: body.0.clone(),
        body_size: body.1,
        num: Num { abstracts: Vec::new(), nums: Vec::new() },
        rels: Vec::new(),
        link_rel: HashMap::new(),
        used_media: BTreeMap::new(),
        targets: BTreeSet::new(),
        bookmark: 0,
        docpr: 0,
        page: 0,
        lists: Vec::new(),
        bullet_num: None,
        list_base: f32::MAX,
        stats: (0, 0, 0),
    };
    // páginas que são destino de links internos
    for p in pages {
        for a in &p.links {
            if let Some(n) = a.target.strip_prefix("P:").and_then(|v| v.parse::<usize>().ok()) {
                w.targets.insert(n);
            }
        }
    }
    let secs = sections(pages);
    let mut doc = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document {NS}><w:body>");
    let mut header_parts: Vec<(String, String)> = Vec::new(); // (nome, xml)
    let mut z = 1usize;
    for (si, sec) in secs.iter().enumerate() {
        // cabeçalho/rodapé da seção: o da primeira página que tem
        let mut sect = String::new();
        let hp = (sec.first..=sec.last).find(|&i| !pages[i].header.is_empty());
        let fp = (sec.first..=sec.last).find(|&i| !pages[i].footer.is_empty());
        let mut title_pg = false;
        for (kind, pi) in [("header", hp), ("footer", fp)] {
            let Some(pi) = pi else { continue };
            let paras = if kind == "header" { &pages[pi].header } else { &pages[pi].footer };
            let xml = header_xml(&mut w, paras, sec.w, sec.left, sec.w - sec.right, pi, kind == "footer");
            let name = format!("{kind}{}.xml", header_parts.len() + 1);
            let rid = w.rel(&name, &format!("http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}"), false);
            header_parts.push((name, format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{xml}")));
            let _ = write!(sect, "<w:{kind}Reference w:type=\"default\" r:id=\"{rid}\"/>");
            // primeira página sem cabeçalho/rodapé
            if pi > sec.first && !title_pg {
                let empty = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:{t} {NS}><w:p/></w:{t}>", t = if kind == "header" { "hdr" } else { "ftr" });
                let name = format!("{kind}{}.xml", header_parts.len() + 1);
                let rid = w.rel(&name, &format!("http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}"), false);
                header_parts.push((name, empty));
                let _ = write!(sect, "<w:{kind}Reference w:type=\"first\" r:id=\"{rid}\"/>");
                title_pg = true;
            }
        }
        let orient = if sec.w > sec.h { " w:orient=\"landscape\"" } else { "" };
        let _ = write!(
            sect,
            "<w:pgSz w:w=\"{}\" w:h=\"{}\"{orient}/><w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/><w:cols w:space=\"720\"/>{}",
            tw(sec.w),
            tw(sec.h),
            tw(sec.top),
            tw(sec.right),
            tw(sec.bottom),
            tw(sec.left),
            tw(sec.header_top),
            tw(sec.footer_bottom),
            if title_pg { "<w:titlePg/>" } else { "" }
        );
        let mut outs: Vec<Out> = Vec::new();
        for pi in sec.first..=sec.last {
            w.page = pi;
            let p = &pages[pi];
            let start = outs.len();
            let ids: Vec<usize> = (0..p.items.len()).collect();
            let segs = segment(&ids, &p.items, 0);
            // uma tabela que continua da página anterior fica como tabela
            // separada depois da quebra: tabelas vizinhas seriam fundidas pelo
            // Word e a quebra cairia em outra linha
            let cursor0 = sec.top;
            w.flow(&segs, &p.items, sec.left, sec.w - sec.right, cursor0, &p.links, &mut outs);
            let _ = flow_bottom(&segs, &p.items);
            // espaçador vazio que o fluxo pôs antes de uma tabela no topo: o
            // parágrafo inicial da página faz esse papel
            if let (Some(Out::P(g)), Some(Out::Raw(_))) = (outs.get(start), outs.get(start + 1)) {
                if g.body.is_empty() && g.ppr.page_break == false && g.ppr.bottom_border.is_none() {
                    outs.remove(start);
                }
            }
            // parágrafo inicial da página (quebra, âncoras e marcador). O espaço
            // antes do 1º parágrafo vira a altura dele: depois de uma quebra de
            // página o LibreOffice ignora o espaço antes.
            let mut lead = 0.0f32;
            match outs.get_mut(start) {
                Some(Out::P(fp)) => {
                    lead = fp.ppr.before;
                    fp.ppr.before = 0.0;
                }
                Some(Out::Raw(_)) => {
                    lead = flow_top(&segs, &p.items) - cursor0;
                }
                None => {}
            }
            let first_is_p = matches!(outs.get(start), Some(Out::P(_)));
            if first_is_p && lead < 1.0 {
                // o 1º parágrafo leva a quebra e as âncoras; sem espaçador
                if let Some(Out::P(fp)) = outs.get_mut(start) {
                    fp.ppr.before = lead.max(0.0);
                }
            } else if pi > sec.first || lead > 0.5 || !p.floats.is_empty() || !p.boxes.is_empty() {
                let h = lead.max(0.05);
                // o espaçador ocupa a altura toda: o parágrafo seguinte começa logo abaixo
                if lead < 1.0 {
                    if let Some(Out::P(fp)) = outs.get_mut(start) {
                        fp.ppr.before = 0.0;
                    }
                }
                outs.insert(start, Out::P(WP { ppr: PPr { line: Some((h, "exact")), mark_size: Some(1.0), ..Default::default() }, body: String::new() }));
            }
            let mut anchors = String::new();
            for f in &p.floats {
                anchors += &w.anchor_pic(f, z);
                z += 1;
            }
            for b in &p.boxes {
                anchors += &w.field_box(b, z + 1000);
                z += 1;
            }
            let bm = if w.targets.contains(&pi) {
                w.bookmark += 1;
                format!("<w:bookmarkStart w:id=\"{0}\" w:name=\"_pagina{1}\"/><w:bookmarkEnd w:id=\"{0}\"/>", w.bookmark, pi + 1)
            } else {
                String::new()
            };
            if let Some(Out::P(fp)) = outs.get_mut(start) {
                if pi > sec.first {
                    fp.ppr.page_break = true;
                }
                fp.body = format!("{bm}{anchors}{}", fp.body);
            }
        }
        if outs.is_empty() || matches!(outs.last(), Some(Out::Raw(_))) {
            outs.push(Out::P(WP { ppr: PPr { line: Some((1.0, "exact")), mark_size: Some(1.0), ..Default::default() }, body: String::new() }));
        }
        let last_sec = si + 1 == secs.len();
        if !last_sec {
            if let Some(Out::P(lp)) = outs.last_mut() {
                lp.ppr.sect = Some(format!("<w:sectPr>{sect}<w:type w:val=\"nextPage\"/></w:sectPr>"));
            }
        }
        doc += &render_outs(outs);
        if last_sec {
            let _ = write!(doc, "<w:sectPr>{sect}</w:sectPr>");
        }
    }
    doc.push_str("</w:body></w:document>");

    report.paragraphs = w.stats.0;
    report.lists = w.stats.1;
    report.headings = w.stats.2;

    // pacote
    let mut rels = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    rels += "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>";
    rels += "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings\" Target=\"settings.xml\"/>";
    rels += "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>";
    for (k, (target, kind, ext)) in w.rels.iter().enumerate() {
        let _ = write!(
            rels,
            "<Relationship Id=\"rId{}\" Type=\"{kind}\" Target=\"{}\"{}/>",
            k + 11,
            xml_escape(target),
            if *ext { " TargetMode=\"External\"" } else { "" }
        );
    }
    rels += "</Relationships>";
    let content_types = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/word/settings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>{}</Types>",
        header_parts
            .iter()
            .map(|(n, _)| format!(
                "<Override PartName=\"/word/{n}\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.{}+xml\"/>",
                if n.starts_with("header") { "header" } else { "footer" }
            ))
            .collect::<String>()
    );
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>";
    let core = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:creator>FiConverter</dc:creator></cp:coreProperties>";
    let styles = styles_xml(&w.body_font, w.body_size);
    let numbering = numbering_xml(&w.num);
    let settings = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:settings xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:defaultTabStop w:val=\"709\"/><w:characterSpacingControl w:val=\"doNotCompress\"/><w:compat><w:compatSetting w:name=\"compatibilityMode\" w:uri=\"http://schemas.microsoft.com/office/word\" w:val=\"{compat}\"/></w:compat></w:settings>");

    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("[Content_Types].xml".into(), content_types.into_bytes()),
        ("_rels/.rels".into(), root_rels.as_bytes().to_vec()),
        ("docProps/core.xml".into(), core.as_bytes().to_vec()),
        ("word/document.xml".into(), doc.into_bytes()),
        ("word/styles.xml".into(), styles.into_bytes()),
        ("word/settings.xml".into(), settings.as_bytes().to_vec()),
        ("word/numbering.xml".into(), numbering.into_bytes()),
        ("word/_rels/document.xml.rels".into(), rels.into_bytes()),
    ];
    for (n, x) in header_parts {
        files.push((format!("word/{n}"), x.into_bytes()));
    }
    for (&m, _) in &w.used_media {
        files.push((format!("word/media/imagem{}.{}", m + 1, media[m].ext), media[m].data.clone()));
    }
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    zip_files(&refs, None)
}

fn styles_xml(font: &str, size: f32) -> String {
    let f = xml_escape(font);
    let hs = (size * 2.0).round() as i32;
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:eastAsia=\"{f}\" w:cs=\"{f}\"/><w:sz w:val=\"{hs}\"/><w:szCs w:val=\"{hs}\"/><w:lang w:val=\"pt-BR\" w:eastAsia=\"en-US\" w:bidi=\"ar-SA\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>"
    );
    for l in 1..=4 {
        let _ = write!(
            s,
            "<w:style w:type=\"paragraph\" w:styleId=\"Titulo{l}\"><w:name w:val=\"heading {l}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:outlineLvl w:val=\"{}\"/></w:pPr></w:style>",
            l - 1
        );
    }
    s += "<w:style w:type=\"character\" w:default=\"1\" w:styleId=\"FontePadrao\"><w:name w:val=\"Default Paragraph Font\"/><w:uiPriority w:val=\"1\"/><w:semiHidden/></w:style><w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TabelaNormal\"><w:name w:val=\"Normal Table\"/><w:semiHidden/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style><w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style></w:styles>";
    s
}

fn numbering_xml(n: &Num) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">");
    let bullets = ["•", "◦", "▪"];
    for (k, (fmt, shape)) in n.abstracts.iter().enumerate() {
        let _ = write!(s, "<w:abstractNum w:abstractNumId=\"{k}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>");
        for l in 0..9 {
            let ind = 360 * (l + 1) + 360;
            if fmt == "bullet" {
                let _ = write!(
                    s,
                    "<w:lvl w:ilvl=\"{l}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{ind}\" w:hanging=\"360\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\"/></w:rPr></w:lvl>",
                    bullets[l % 3]
                );
            } else {
                let text = xml_escape(&shape.replace("%1", &format!("%{}", l + 1)));
                let _ = write!(
                    s,
                    "<w:lvl w:ilvl=\"{l}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{fmt}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{ind}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
                );
            }
        }
        s.push_str("</w:abstractNum>");
    }
    for (k, (abs, start)) in n.nums.iter().enumerate() {
        let _ = write!(s, "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{abs}\"/>", k + 1);
        if *start != 1 || n.abstracts[*abs].0 != "bullet" {
            for l in 0..9 {
                let _ = write!(s, "<w:lvlOverride w:ilvl=\"{l}\"><w:startOverride w:val=\"{}\"/></w:lvlOverride>", if l == 0 { *start } else { 1 });
            }
        }
        s.push_str("</w:num>");
    }
    s.push_str("</w:numbering>");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers() {
        assert_eq!(parse_marker("3."), Some(("decimal", 3, "%1.".into())));
        assert_eq!(parse_marker("b)"), Some(("lowerLetter", 2, "%1)".into())));
        assert_eq!(parse_marker("(4)"), Some(("decimal", 4, "(%1)".into())));
        assert_eq!(parse_marker("iv."), Some(("lowerRoman", 4, "%1.".into())));
        assert_eq!(parse_marker("•"), None);
    }

    #[test]
    fn page_numbers() {
        assert!(is_page_number("Página 3"));
        assert!(is_page_number("- 12 -"));
        assert!(is_page_number("3 de 10"));
        assert!(is_page_number("Page 2 of 9"));
        assert!(!is_page_number("Capítulo 3"));
        assert!(!is_page_number("Relatório 2024"));
    }

    #[test]
    fn fonts() {
        assert_eq!(word_font("Carlito"), "Calibri");
        assert_eq!(word_font("ABCDEF+Liberation Serif"), "Times New Roman");
        assert_eq!(word_font("Verdana"), "Verdana");
    }
}
