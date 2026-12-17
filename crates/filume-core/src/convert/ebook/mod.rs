//! Livros digitais: EPUB e MOBI, lidos e gravados aqui mesmo (sem Calibre,
//! sem Pandoc). O conteúdo passa por um modelo saneado (`html`), então só
//! sai do outro lado texto, formatação, tabelas, imagens de dentro do livro
//! e links http(s)/mailto.

pub mod epub;
pub mod html;
pub mod mobi;

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use html::{Block, Inl, PKind};

use super::doc;

pub type Result<T> = std::result::Result<T, String>;

pub const DRM: &str = "O livro tem proteção contra cópia (DRM). Livros comprados com DRM não podem ser convertidos; use um livro sem proteção.";

// ------------------------------------------------------------------ modelo

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImgKind {
    Jpeg,
    Png,
    Gif,
}

impl ImgKind {
    pub fn ext(self) -> &'static str {
        match self {
            ImgKind::Jpeg => "jpg",
            ImgKind::Png => "png",
            ImgKind::Gif => "gif",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            ImgKind::Jpeg => "image/jpeg",
            ImgKind::Png => "image/png",
            ImgKind::Gif => "image/gif",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Image {
    pub data: Vec<u8>,
    pub kind: ImgKind,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub title: String,
    pub authors: Vec<String>,
    /// BCP 47 ("pt-BR", "en"...). Vazio = desconhecido.
    pub language: String,
    pub publisher: String,
    pub description: String,
    pub date: String,
    pub identifier: String,
    pub subjects: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub title: String,
    /// Id do começo do capítulo (alvo de links e do sumário).
    pub id: String,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug)]
pub struct TocEntry {
    pub title: String,
    pub target: String,
    pub depth: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Book {
    pub meta: Meta,
    pub chapters: Vec<Chapter>,
    pub images: Vec<Image>,
    pub toc: Vec<TocEntry>,
    pub cover: Option<usize>,
    pub notes: Vec<String>,
}

impl Book {
    pub fn text_chars(&self) -> usize {
        let mut n = 0;
        for c in &self.chapters {
            html::visit(&c.blocks, &mut |b| {
                if let Block::Para { inl, .. } = b {
                    for i in inl {
                        if let Inl::Text(t, _) = i {
                            n += t.chars().filter(|c| !c.is_whitespace()).count();
                        }
                    }
                }
            });
        }
        n
    }

    /// Tira links para âncoras que não existem e imagens que não são usadas;
    /// garante títulos e sumário.
    pub fn finish(&mut self) {
        let mut defined: HashSet<String> = HashSet::new();
        let mut order: HashMap<String, usize> = HashMap::new();
        for c in &self.chapters {
            defined.insert(c.id.clone());
            let n = order.len();
            order.entry(c.id.clone()).or_insert(n);
            let mut v = Vec::new();
            html::ids(&c.blocks, &mut v);
            for id in &v {
                let n = order.len();
                order.entry(id.clone()).or_insert(n);
            }
            defined.extend(v);
        }
        for c in &mut self.chapters {
            html::map_links(&mut c.blocks, &mut |id| defined.contains(id).then(|| id.to_string()));
        }
        self.toc.retain(|t| defined.contains(&t.target) && !t.title.trim().is_empty());
        // leitores exigem o sumário na ordem de leitura
        let pos = |t: &TocEntry| order.get(&t.target).copied().unwrap_or(usize::MAX);
        if self.toc.windows(2).any(|w| pos(&w[0]) > pos(&w[1])) {
            self.toc.sort_by_key(|t| pos(t));
        }
        self.fill_titles();
        if self.toc.is_empty() {
            self.toc = self.chapters.iter().map(|c| TocEntry { title: c.title.clone(), target: c.id.clone(), depth: 0 }).collect();
        }
        // profundidade sem saltos (1, 2, 3... nunca 1 → 3)
        let mut prev: i32 = -1;
        for t in &mut self.toc {
            let d = (t.depth as i32).min(prev + 1).max(0);
            t.depth = d as u8;
            prev = d;
        }
        if self.meta.title.trim().is_empty() {
            self.meta.title = self.chapters.first().map(|c| c.title.clone()).unwrap_or_else(|| "Livro".into());
        }
        self.meta.title = clip(&self.meta.title, 300);
        if let Some(c) = self.cover {
            if c >= self.images.len() {
                self.cover = None;
            }
        }
    }
}

pub fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

// ------------------------------------------------------------------ imagens

const MAX_IMAGE_BYTES: usize = 40 << 20;
const MAX_PIXELS: u64 = 120_000_000;

fn sniff(d: &[u8]) -> Option<ImgKind> {
    if d.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImgKind::Jpeg)
    } else if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImgKind::Png)
    } else if d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a") {
        Some(ImgKind::Gif)
    } else {
        None
    }
}

fn dims(d: &[u8]) -> Option<(u32, u32)> {
    let r = image::ImageReader::new(Cursor::new(d)).with_guessed_format().ok()?;
    let (w, h) = r.into_dimensions().ok()?;
    (w > 0 && h > 0 && (w as u64) * (h as u64) <= MAX_PIXELS).then_some((w, h))
}

fn decode_rgba(d: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let r = std::panic::catch_unwind(|| {
        let mut rd = image::ImageReader::new(Cursor::new(d)).with_guessed_format().ok()?;
        let mut lim = image::Limits::default();
        lim.max_alloc = Some(1 << 30);
        rd.limits(lim);
        let im = rd.decode().ok()?;
        let im = im.to_rgba8();
        let (w, h) = im.dimensions();
        Some((im.into_raw(), w, h))
    });
    r.ok().flatten()
}

fn shrink(rgba: Vec<u8>, w: u32, h: u32, max_side: u32) -> (Vec<u8>, u32, u32) {
    if w.max(h) <= max_side {
        return (rgba, w, h);
    }
    let k = max_side as f64 / w.max(h) as f64;
    let (nw, nh) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
    let Some(img) = image::RgbaImage::from_raw(w, h, rgba.clone()) else { return (rgba, w, h) };
    let r = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Lanczos3);
    (r.into_raw(), nw, nh)
}

fn opaque(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4).all(|p| p[3] == 255)
}

/// Imagem de dentro do livro: JPEG/PNG/GIF ficam como estão; os outros
/// formatos (WebP, BMP, TIFF, SVG...) viram PNG ou JPEG.
pub fn load_image(data: &[u8], work: &Path) -> Option<Image> {
    if data.is_empty() || data.len() > MAX_IMAGE_BYTES {
        return None;
    }
    if let Some(kind) = sniff(data) {
        let (w, h) = dims(data)?;
        return Some(Image { data: data.to_vec(), kind, w, h });
    }
    let (rgba, w, h) = match decode_rgba(data) {
        Some(x) => x,
        None => {
            // SVG: desenhado pelo mesmo leitor do FiIMG (sem scripts nem arquivos de fora)
            let head = &data[..data.len().min(4096)];
            let txt = String::from_utf8_lossy(head).to_ascii_lowercase();
            if !txt.contains("<svg") {
                return None;
            }
            let p = work.join(format!("livro-img-{}.svg", data.len()));
            std::fs::write(&p, data).ok()?;
            let ph = crate::photo::load(&p, 1600).ok();
            let _ = std::fs::remove_file(&p);
            let f = ph?.frames.into_iter().next()?;
            (f.rgba, f.width, f.height)
        }
    };
    let (rgba, w, h) = shrink(rgba, w, h, 3000);
    let (bytes, kind) = if opaque(&rgba) {
        (super::exec::encode_still(&rgba, w, h, "jpg", 0, [255, 255, 255]).ok()?, ImgKind::Jpeg)
    } else {
        (super::exec::encode_still(&rgba, w, h, "png", 0, [255, 255, 255]).ok()?, ImgKind::Png)
    };
    Some(Image { data: bytes, kind, w, h })
}

/// Versão para o Kindle antigo: JPEG ou GIF (PNG vira GIF se tiver até 256
/// cores, senão JPEG), no máximo 2400 px e uns 2 MB.
pub fn kindle_image(img: &Image) -> Image {
    let small = img.w.max(img.h) <= 2400 && img.data.len() <= 2 << 20;
    if small && img.kind != ImgKind::Png {
        return img.clone();
    }
    let Some((rgba, w, h)) = decode_rgba(&img.data) else { return img.clone() };
    let (rgba, w, h) = shrink(rgba, w, h, 2400);
    if img.kind == ImgKind::Png || img.kind == ImgKind::Gif {
        let mut colors: HashSet<[u8; 4]> = HashSet::new();
        for p in rgba.chunks_exact(4) {
            colors.insert([p[0], p[1], p[2], if p[3] < 128 { 0 } else { 255 }]);
            if colors.len() > 256 {
                break;
            }
        }
        if colors.len() <= 256 {
            if let Ok(g) = super::exec::encode_still(&rgba, w, h, "gif", 0, [255, 255, 255]) {
                return Image { data: g, kind: ImgKind::Gif, w, h };
            }
        }
    }
    for q in [0u8, 1, 2] {
        if let Ok(j) = super::exec::encode_still(&rgba, w, h, "jpg", q, [255, 255, 255]) {
            if j.len() <= 2 << 20 || q == 2 {
                return Image { data: j, kind: ImgKind::Jpeg, w, h };
            }
        }
    }
    img.clone()
}

pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn base64_encode(d: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

// ------------------------------------------------------------------ uma página só

pub const CSS: &str = "body { margin: 0 3%; line-height: 1.45; }
p { margin: 0.35em 0; }
h1, h2, h3, h4, h5, h6 { line-height: 1.2; margin: 1.1em 0 0.5em; page-break-after: avoid; }
img { max-width: 100%; height: auto; }
blockquote { margin: 0.6em 1.5em; }
pre { white-space: pre-wrap; font-size: 0.85em; }
table { border-collapse: collapse; margin: 0.6em 0; }
td, th { border: 1px solid #999; padding: 0.2em 0.4em; vertical-align: top; }
.legenda { text-align: center; font-size: 0.9em; font-style: italic; }
.capa { text-align: center; margin: 0; }
";

/// O livro numa página HTML. `embed`: imagens dentro do arquivo (data:).
pub fn to_html_page(book: &Book, embed: bool) -> String {
    let src = |i: usize| -> String {
        match book.images.get(i) {
            Some(im) if embed => format!("data:{};base64,{}", im.kind.mime(), base64_encode(&im.data)),
            _ => String::new(),
        }
    };
    let href = |id: &str| format!("#{id}");
    let mut w = html::Writer::new(html::Mode::Html, &href, &src);
    let lang = if book.meta.language.is_empty() { "pt-BR".to_string() } else { book.meta.language.clone() };
    w.out.push_str(&format!(
        "<!DOCTYPE html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n",
        html::esc(&lang),
        html::esc(&book.meta.title)
    ));
    if !book.meta.authors.is_empty() {
        w.out.push_str(&format!("<meta name=\"author\" content=\"{}\"/>\n", html::esc(&book.meta.authors.join(", "))));
    }
    w.out.push_str(&format!("<style>\n{CSS}</style>\n</head>\n<body>\n"));
    if let (Some(c), true) = (book.cover, embed) {
        w.out.push_str(&format!("<p class=\"capa\"><img src=\"{}\" alt=\"Capa\"/></p>\n", src(c)));
    }
    for (i, c) in book.chapters.iter().enumerate() {
        // quebra no primeiro bloco: o LibreOffice ignora quebra em <section>
        let brk = i > 0 || (book.cover.is_some() && embed);
        w.out.push_str(&format!("<section id=\"{}\">\n", html::esc(&c.id)));
        match c.blocks.first() {
            Some(Block::Para { .. }) if brk => {
                let mut b = c.blocks.clone();
                if let Some(Block::Para { at, .. }) = b.first_mut() {
                    at.brk = true;
                }
                w.blocks(&b);
            }
            _ => {
                if brk {
                    w.out.push_str("<p style=\"page-break-before:always;margin:0\"></p>\n");
                }
                w.blocks(&c.blocks);
            }
        }
        w.out.push_str("</section>\n");
    }
    w.out.push_str("</body>\n</html>\n");
    w.out
}

/// Texto do livro no modelo de documento simples (TXT, Markdown, DOCX sem imagens).
pub fn to_doc(book: &Book) -> doc::Doc {
    let mut d = doc::from_html(&to_html_page(book, false), &book.meta.title);
    d.title = book.meta.title.clone();
    d.notes.clear();
    d
}

// ------------------------------------------------------------------ a partir de uma página HTML

struct PageRes<'a> {
    ids: HashMap<String, String>,
    images: Vec<Image>,
    seen: HashMap<String, Option<usize>>,
    work: &'a Path,
}

impl html::Res for PageRes<'_> {
    fn link(&mut self, href: &str) -> Option<String> {
        if let Some(f) = href.strip_prefix('#') {
            return (!f.is_empty()).then(|| format!("#{}", self.id(f)));
        }
        doc::safe_url(href)
    }
    fn img(&mut self, src: &str) -> Option<usize> {
        let rest = src.strip_prefix("data:")?;
        if let Some(i) = self.seen.get(src) {
            return *i;
        }
        let (head, b64) = rest.split_once(',')?;
        let r = if head.ends_with(";base64") {
            base64_decode(b64).and_then(|d| load_image(&d, self.work)).map(|im| {
                self.images.push(im);
                self.images.len() - 1
            })
        } else {
            None
        };
        if self.seen.len() < 10_000 {
            self.seen.insert(src.to_string(), r);
        }
        r
    }
    fn id(&mut self, raw: &str) -> String {
        let n = self.ids.len();
        self.ids.entry(raw.to_string()).or_insert_with(|| format!("n{n}")).clone()
    }
}

pub fn dropped_notes(d: &html::Dropped, notes: &mut Vec<String>) {
    if d.images > 0 {
        notes.push(format!("{} imagem(ns) que não estavam dentro do arquivo (ou estavam danificadas) ficaram de fora.", d.images));
    }
    if d.media > 0 {
        notes.push(format!("{} áudio(s)/vídeo(s) ficaram de fora (livros digitais comuns não tocam mídia).", d.media));
    }
    if d.forms > 0 {
        notes.push("Campos de formulário ficaram de fora.".into());
    }
    if d.svg > 0 {
        notes.push(format!("{} desenho(s) SVG embutido(s) no texto ficaram de fora.", d.svg));
    }
}

/// Divide um texto corrido em capítulos: nas quebras de página; senão nos
/// títulos de nível 1 (ou 2, se houver só um título 1).
pub fn split_chapters(blocks: Vec<Block>) -> Vec<Vec<Block>> {
    let parts = html::split_breaks(blocks);
    if parts.len() > 1 {
        return parts;
    }
    let blocks = parts.into_iter().next().unwrap_or_default();
    let count = |n: u8| blocks.iter().filter(|b| matches!(b, Block::Para { kind: PKind::H(h), .. } if *h == n)).count();
    let level = if count(1) >= 2 {
        1
    } else if count(2) >= 2 {
        2
    } else {
        return vec![blocks];
    };
    let mut out: Vec<Vec<Block>> = vec![Vec::new()];
    for b in blocks {
        let cut = matches!(&b, Block::Para { kind: PKind::H(h), .. } if *h == level);
        if cut && html::has_text(out.last().unwrap()) {
            out.push(Vec::new());
        }
        out.last_mut().unwrap().push(b);
    }
    out
}

/// Sumário com os capítulos e os subtítulos logo abaixo deles.
pub fn build_toc(book: &mut Book) {
    let mut toc = Vec::new();
    let mut k = 0usize;
    for c in &mut book.chapters {
        toc.push(TocEntry { title: c.title.clone(), target: c.id.clone(), depth: 0 });
        let top = html::first_heading(&c.blocks).map(|(n, _)| n).unwrap_or(0);
        if top == 0 {
            continue;
        }
        let mut first = true;
        for b in c.blocks.iter_mut() {
            if let Block::Para { kind: PKind::H(n), at, inl } = b {
                if *n == top && first {
                    first = false;
                    continue;
                }
                if *n == top + 1 || (*n == top && !first) {
                    let t = html::plain(inl);
                    if t.is_empty() {
                        continue;
                    }
                    let id = at.id.get_or_insert_with(|| {
                        k += 1;
                        format!("t{k}")
                    });
                    toc.push(TocEntry { title: clip(&t, 200), target: id.clone(), depth: if *n == top { 0 } else { 1 } });
                }
            }
        }
    }
    book.toc = toc;
}

/// Livro a partir de uma página HTML (Markdown/TXT convertidos, documento do
/// Office exportado). Imagens só se vierem embutidas (data:).
pub fn from_html_page(src: &str, fallback_title: &str, work: &Path) -> Book {
    let page = html::parse(src);
    let mut sheet = html::Sheet::default();
    for c in &page.css {
        sheet.add(c);
    }
    let mut res = PageRes { ids: HashMap::new(), images: Vec::new(), seen: HashMap::new(), work };
    let (blocks, dropped) = {
        let mut s = html::Sanitizer::new(&sheet, &mut res);
        let b = s.page(&page.root);
        (b, std::mem::take(&mut s.dropped))
    };
    let mut book = Book { images: std::mem::take(&mut res.images), ..Default::default() };
    let mut d = dropped;
    d.svg += page.svg_dropped;
    dropped_notes(&d, &mut book.notes);
    let html_el = page.root.find("html");
    book.meta.language = html_el.and_then(|h| h.attr("lang").or(h.attr("xml:lang"))).unwrap_or("pt-BR").trim().to_string();
    let mut metas = Vec::new();
    page.root.find_all("meta", &mut metas);
    for m in metas {
        let name = m.attr("name").unwrap_or("").to_ascii_lowercase();
        let content = m.attr("content").unwrap_or("").trim().to_string();
        if content.is_empty() {
            continue;
        }
        match name.as_str() {
            "author" | "dc.creator" => book.meta.authors.push(content),
            "description" | "dc.description" => book.meta.description = content,
            _ => {}
        }
    }
    let parts = split_chapters(blocks);
    for (i, p) in parts.into_iter().enumerate() {
        book.chapters.push(Chapter { title: String::new(), id: format!("c{i}"), blocks: p });
    }
    book.meta.title = if !page.title.trim().is_empty() {
        page.title.trim().to_string()
    } else {
        book.chapters.iter().find_map(|c| html::first_heading(&c.blocks).map(|h| h.1)).unwrap_or_else(|| fallback_title.to_string())
    };
    // o primeiro título do primeiro capítulo serve de título do livro se não houver outro
    book.fill_titles();
    build_toc(&mut book);
    book.finish();
    book
}

impl Book {
    /// Título de cada capítulo: o dado, o primeiro título do texto ou "Capítulo N".
    pub fn fill_titles(&mut self) {
        let book_title = self.meta.title.clone();
        let n = self.chapters.len();
        for (i, c) in self.chapters.iter_mut().enumerate() {
            if c.title.trim().is_empty() {
                c.title = match html::first_heading(&c.blocks) {
                    Some((_, t)) => t,
                    None if n == 1 && !book_title.is_empty() => book_title.clone(),
                    None => format!("Capítulo {}", i + 1),
                };
            }
            c.title = clip(&c.title, 200);
        }
    }
}

// ------------------------------------------------------------------ data de hoje (EPUB)

/// "AAAA-MM-DDThh:mm:ssZ" agora.
pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // dias desde 1970 → data civil (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Identificador estável a partir do conteúdo (forma de UUID).
pub fn content_uuid(book: &Book) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut feed = |s: &str| {
        for b in s.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
            h2 = h2.rotate_left(5) ^ (b as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    };
    feed(&book.meta.title);
    feed(&book.meta.authors.join(","));
    for c in &book.chapters {
        feed(&c.title);
    }
    feed(&book.text_chars().to_string());
    let x = format!("{h:016x}{h2:016x}");
    format!("urn:uuid:{}-{}-4{}-a{}-{}", &x[0..8], &x[8..12], &x[13..16], &x[17..20], &x[20..32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        for s in [&b""[..], b"a", b"ab", b"abc", b"\x00\xff\x10livro"] {
            assert_eq!(base64_decode(&base64_encode(s)).unwrap(), s);
        }
    }

    #[test]
    fn page_to_book() {
        let dir = std::env::temp_dir();
        let png = super::super::exec::encode_still(&[255, 0, 0, 255].repeat(4), 2, 2, "png", 0, [255, 255, 255]).unwrap();
        let src = format!(
            "<html lang=\"pt-BR\"><head><title>Meu livro</title><meta name=\"author\" content=\"Ana\"></head><body>\
             <h1>Um</h1><p>Texto <a href=\"#fim\">fim</a> <img src=\"data:image/png;base64,{}\" alt=\"x\"></p>\
             <h2>Sub</h2><p>mais</p><h1>Dois</h1><p id=\"fim\">acabou</p><p><a href=\"#nada\">quebrado</a></p></body></html>",
            base64_encode(&png)
        );
        let b = from_html_page(&src, "x", &dir);
        assert_eq!(b.meta.title, "Meu livro");
        assert_eq!(b.meta.authors, vec!["Ana".to_string()]);
        assert_eq!(b.chapters.len(), 2);
        assert_eq!(b.images.len(), 1);
        assert_eq!(b.toc.len(), 3, "{:?}", b.toc);
        assert_eq!(b.toc[1].depth, 1);
        let html = to_html_page(&b, true);
        assert!(html.contains("data:image/png;base64,"));
        assert!(html.contains("href=\"#n0\""));
        assert!(!html.contains("#n1"), "link para âncora inexistente sai");
        assert!(now_utc().ends_with('Z'));
    }
}
