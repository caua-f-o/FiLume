//! EPUB 2/3: leitura (com limites contra bombas de ZIP e recusa de DRM) e
//! escrita em EPUB 3 com NCX (para leitores antigos).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;

use super::html::{self, Block, Inl, PKind};
use super::{clip, content_uuid, load_image, now_utc, Book, Chapter, Image, Result, TocEntry, CSS, DRM};
use crate::convert::doc;

const MAX_ENTRY: u64 = 64 << 20;
const MAX_TOTAL: u64 = 1 << 30;
const MAX_FILES: usize = 20_000;

struct Zip<'a> {
    ar: zip::ZipArchive<Cursor<&'a [u8]>>,
    /// nome em minúsculas → nome real
    lower: HashMap<String, String>,
    names: HashSet<String>,
    budget: u64,
}

impl<'a> Zip<'a> {
    fn open(data: &'a [u8]) -> Result<Self> {
        let ar = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| "O arquivo EPUB está danificado (não abre como ZIP).".to_string())?;
        if ar.len() > MAX_FILES {
            return Err("O EPUB tem arquivos internos demais.".into());
        }
        let names: HashSet<String> = ar.file_names().map(String::from).collect();
        let lower = names.iter().map(|n| (n.to_lowercase(), n.clone())).collect();
        Ok(Zip { ar, lower, names, budget: MAX_TOTAL })
    }
    fn real(&self, path: &str) -> Option<String> {
        if self.names.contains(path) {
            Some(path.to_string())
        } else {
            self.lower.get(&path.to_lowercase()).cloned()
        }
    }
    fn get(&mut self, path: &str) -> Option<Vec<u8>> {
        let real = self.real(path)?;
        let f = self.ar.by_name(&real).ok()?;
        if f.size() > MAX_ENTRY || f.size() > self.budget {
            return None;
        }
        let mut v = Vec::with_capacity(f.size() as usize);
        f.take(MAX_ENTRY.min(self.budget) + 1).read_to_end(&mut v).ok()?;
        if v.len() as u64 > MAX_ENTRY.min(self.budget) {
            return None;
        }
        self.budget -= v.len() as u64;
        Some(v)
    }
    fn text(&mut self, path: &str) -> Option<String> {
        self.get(path).map(|d| super::super::exec::decode_text(&d))
    }
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pct_encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// `href` relativo a `base` (arquivo dentro do EPUB) → (caminho, fragmento).
fn resolve(base: &str, href: &str) -> Option<(String, Option<String>)> {
    let href = href.trim();
    let (path, frag) = match href.split_once('#') {
        Some((p, f)) => (p, (!f.is_empty()).then(|| pct_decode(f))),
        None => (href, None),
    };
    let path = path.split('?').next().unwrap_or("");
    if path.contains(':') {
        return None; // esquema (http:, file:, javascript:...)
    }
    if path.is_empty() {
        return Some((base.to_string(), frag));
    }
    let path = pct_decode(path);
    let full = if let Some(abs) = path.strip_prefix('/') {
        abs.to_string()
    } else {
        let dir = base.rfind('/').map(|i| &base[..=i]).unwrap_or("");
        format!("{dir}{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in full.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Some((parts.join("/"), frag))
}

struct EpubRes<'a, 'z> {
    zip: &'a mut Zip<'z>,
    work: &'a Path,
    cur: String,
    ids: HashMap<(String, String), String>,
    chapter_of: HashMap<String, String>,
    images: Vec<Image>,
    seen: HashMap<String, Option<usize>>,
}

impl EpubRes<'_, '_> {
    fn gid(&mut self, path: &str, frag: &str) -> String {
        let n = self.ids.len();
        self.ids.entry((path.to_string(), frag.to_string())).or_insert_with(|| format!("n{n}")).clone()
    }
    fn image_at(&mut self, path: &str) -> Option<usize> {
        if let Some(r) = self.seen.get(path) {
            return *r;
        }
        let r = self.zip.get(path).and_then(|d| load_image(&d, self.work)).map(|im| {
            self.images.push(im);
            self.images.len() - 1
        });
        self.seen.insert(path.to_string(), r);
        r
    }
}

impl html::Res for EpubRes<'_, '_> {
    fn link(&mut self, href: &str) -> Option<String> {
        if let Some(u) = doc::safe_url(href) {
            return Some(u);
        }
        let (path, frag) = resolve(&self.cur, href)?;
        match frag {
            Some(f) => Some(format!("#{}", self.gid(&path, &f))),
            None => self.chapter_of.get(&path).map(|c| format!("#{c}")),
        }
    }
    fn img(&mut self, src: &str) -> Option<usize> {
        let (path, _) = resolve(&self.cur, src)?;
        self.image_at(&path)
    }
    fn id(&mut self, raw: &str) -> String {
        let cur = self.cur.clone();
        self.gid(&cur, raw)
    }
}

struct Item {
    path: String,
    media: String,
    props: String,
}

fn strip_tags(s: &str) -> String {
    let p = html::parse(s);
    p.root.text().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lê um EPUB.
pub fn read(data: &[u8], work: &Path, progress: &mut dyn FnMut(f64) -> bool) -> Result<Book> {
    let mut zip = Zip::open(data)?;
    // DRM: só a ofuscação de fontes é aceita (e as fontes não são usadas)
    if zip.real("META-INF/rights.xml").is_some() {
        return Err(DRM.into());
    }
    if let Some(enc) = zip.text("META-INF/encryption.xml") {
        let p = html::parse(&enc);
        let mut methods = Vec::new();
        p.root.find_all("encryptionmethod", &mut methods);
        let fonts_only = methods.iter().all(|m| {
            let a = m.attr("algorithm").unwrap_or("");
            a == "http://www.idpf.org/2008/embedding" || a == "http://ns.adobe.com/pdf/enc#RC"
        });
        if !fonts_only {
            return Err(DRM.into());
        }
    }
    let opf_path = zip
        .text("META-INF/container.xml")
        .and_then(|c| {
            let p = html::parse(&c);
            let mut roots = Vec::new();
            p.root.find_all("rootfile", &mut roots);
            roots.iter().find_map(|r| r.attr("full-path").map(|s| pct_decode(s.trim())))
        })
        .or_else(|| zip.names.iter().find(|n| n.to_lowercase().ends_with(".opf")).cloned())
        .ok_or("O EPUB está incompleto (falta o arquivo de pacote .opf).")?;
    let opf_src = zip.text(&opf_path).ok_or("O EPUB está incompleto (o arquivo de pacote não abre).")?;
    let opf = html::parse(&opf_src);
    let mut book = Book::default();

    // metadados
    let mut cover_id: Option<String> = None;
    if let Some(md) = opf.root.find("metadata") {
        for e in md.children() {
            let t = e.text().split_whitespace().collect::<Vec<_>>().join(" ");
            match e.local() {
                "title" if book.meta.title.is_empty() => book.meta.title = t,
                "creator" if !t.is_empty() && book.meta.authors.len() < 20 => book.meta.authors.push(t),
                "language" if book.meta.language.is_empty() => book.meta.language = t,
                "publisher" if book.meta.publisher.is_empty() => book.meta.publisher = t,
                "description" if book.meta.description.is_empty() => book.meta.description = clip(&strip_tags(&e.text()), 4000),
                "date" if book.meta.date.is_empty() => book.meta.date = t,
                "identifier" if book.meta.identifier.is_empty() => book.meta.identifier = t,
                "subject" if !t.is_empty() && book.meta.subjects.len() < 20 => book.meta.subjects.push(t),
                "meta" => {
                    if e.attr("name") == Some("cover") {
                        cover_id = e.attr("content").map(String::from);
                    }
                    if e.attr("property") == Some("rendition:layout") && t == "pre-paginated" {
                        book.notes.push("O livro tem páginas de layout fixo (como revistas e livros infantis): o texto foi refeito em fluxo e a disposição original muda.".into());
                    }
                }
                _ => {}
            }
        }
    }
    // manifesto e espinha
    let mut items: HashMap<String, Item> = HashMap::new();
    if let Some(m) = opf.root.find("manifest") {
        for it in m.children().filter(|e| e.local() == "item") {
            let (Some(id), Some(href)) = (it.attr("id"), it.attr("href")) else { continue };
            let Some((path, _)) = resolve(&opf_path, href) else { continue };
            items.insert(
                id.to_string(),
                Item { path, media: it.attr("media-type").unwrap_or("").to_ascii_lowercase(), props: it.attr("properties").unwrap_or("").to_string() },
            );
        }
    }
    let spine_el = opf.root.find("spine");
    let mut spine: Vec<(String, String)> = Vec::new(); // (caminho, media)
    if let Some(s) = spine_el {
        for r in s.children().filter(|e| e.local() == "itemref") {
            if let Some(it) = r.attr("idref").and_then(|i| items.get(i)) {
                if !spine.iter().any(|(p, _)| *p == it.path) {
                    spine.push((it.path.clone(), it.media.clone()));
                }
            }
        }
    }
    if spine.is_empty() {
        return Err("O EPUB não tem conteúdo (a lista de capítulos está vazia).".into());
    }
    // capa
    let cover_path = items
        .values()
        .find(|i| i.props.split_whitespace().any(|p| p == "cover-image"))
        .map(|i| i.path.clone())
        .or_else(|| cover_id.as_ref().and_then(|c| items.get(c)).filter(|i| i.media.starts_with("image/")).map(|i| i.path.clone()));
    // sumário: nav (EPUB 3) ou NCX (EPUB 2)
    let mut raw_toc: Vec<(String, String, Option<String>, u8)> = Vec::new();
    let nav = items.values().find(|i| i.props.split_whitespace().any(|p| p == "nav")).map(|i| i.path.clone());
    if let Some(np) = nav {
        if let Some(src) = zip.text(&np) {
            let p = html::parse(&src);
            let mut navs = Vec::new();
            p.root.find_all("nav", &mut navs);
            let toc_nav = navs.iter().find(|n| n.attr("epub:type").is_some_and(|t| t.contains("toc"))).or(navs.first());
            fn walk_ol(ol: &html::El, depth: u8, base: &str, out: &mut Vec<(String, String, Option<String>, u8)>) {
                for li in ol.children().filter(|e| e.local() == "li") {
                    for c in li.children() {
                        match c.local() {
                            "a" => {
                                let title = c.text().split_whitespace().collect::<Vec<_>>().join(" ");
                                if let Some((p, f)) = c.attr("href").and_then(|h| resolve(base, h)) {
                                    if out.len() < 5000 {
                                        out.push((title, p, f, depth));
                                    }
                                }
                            }
                            "ol" => walk_ol(c, depth.saturating_add(1).min(5), base, out),
                            _ => {}
                        }
                    }
                }
            }
            if let Some(ol) = toc_nav.and_then(|n| n.find("ol")) {
                walk_ol(ol, 0, &np, &mut raw_toc);
            }
        }
    }
    if raw_toc.is_empty() {
        let ncx = spine_el.and_then(|s| s.attr("toc")).and_then(|t| items.get(t)).or_else(|| items.values().find(|i| i.media == "application/x-dtbncx+xml")).map(|i| i.path.clone());
        if let Some(np) = ncx {
            if let Some(src) = zip.text(&np) {
                let p = html::parse(&src);
                fn walk_np(e: &html::El, depth: u8, base: &str, out: &mut Vec<(String, String, Option<String>, u8)>) {
                    for n in e.children().filter(|c| c.local() == "navpoint") {
                        let title = n.find("navlabel").map(|l| l.text()).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
                        if let Some((p, f)) = n.children().find(|c| c.local() == "content").and_then(|c| c.attr("src")).and_then(|s| resolve(base, s)) {
                            if out.len() < 5000 {
                                out.push((title, p, f, depth));
                            }
                        }
                        walk_np(n, depth.saturating_add(1).min(5), base, out);
                    }
                }
                if let Some(map) = p.root.find("navmap") {
                    walk_np(map, 0, &np, &mut raw_toc);
                }
            }
        }
    }

    // capítulos
    let mut res = EpubRes { zip: &mut zip, work, cur: String::new(), ids: HashMap::new(), chapter_of: HashMap::new(), images: Vec::new(), seen: HashMap::new() };
    for (i, (p, _)) in spine.iter().enumerate() {
        res.chapter_of.insert(p.clone(), format!("c{i}"));
    }
    let mut css_cache: HashMap<String, String> = HashMap::new();
    let mut dropped = html::Dropped::default();
    let total = spine.len();
    for (i, (path, media)) in spine.iter().enumerate() {
        if !progress(i as f64 / total as f64) {
            return Err(super::super::exec::CANCELLED.into());
        }
        res.cur = path.clone();
        let id = format!("c{i}");
        if media.starts_with("image/") {
            if let Some(img) = res.image_at(path) {
                let inl = vec![Inl::Img { img, alt: String::new(), style: Default::default() }];
                book.chapters.push(Chapter { title: String::new(), id, blocks: vec![Block::Para { kind: PKind::P, at: Default::default(), inl }] });
            }
            continue;
        }
        let Some(src) = res.zip.text(path) else { continue };
        let page = html::parse(&src);
        if page.truncated {
            book.notes.push("Um capítulo era grande demais e foi cortado.".into());
        }
        let mut sheet = html::Sheet::default();
        for s in &page.sheets {
            if let Some((sp, _)) = resolve(path, s) {
                if !css_cache.contains_key(&sp) {
                    let t = res.zip.text(&sp).unwrap_or_default();
                    css_cache.insert(sp.clone(), t);
                }
                sheet.add(&css_cache[&sp]);
            }
        }
        for c in &page.css {
            sheet.add(c);
        }
        dropped.svg += page.svg_dropped;
        let blocks = {
            let mut s = html::Sanitizer::new(&sheet, &mut res);
            let b = s.page(&page.root);
            dropped.images += s.dropped.images;
            dropped.media += s.dropped.media;
            dropped.forms += s.dropped.forms;
            b
        };
        book.chapters.push(Chapter { title: String::new(), id, blocks });
    }
    // sumário com os ids globais
    let mut toc = Vec::new();
    for (title, path, frag, depth) in &raw_toc {
        let target = match frag {
            Some(f) => match res.ids.get(&(path.clone(), f.clone())) {
                Some(g) => g.clone(),
                None => match res.chapter_of.get(path) {
                    Some(c) => c.clone(),
                    None => continue,
                },
            },
            None => match res.chapter_of.get(path) {
                Some(c) => c.clone(),
                None => continue,
            },
        };
        // o título do capítulo vem do sumário quando aponta para o começo dele
        if let Some(ch) = book.chapters.iter_mut().find(|c| c.id == target) {
            if ch.title.is_empty() {
                ch.title = title.clone();
            }
        }
        toc.push(TocEntry { title: clip(title, 200), target, depth: *depth });
    }
    let cover = cover_path.as_ref().and_then(|p| res.image_at(p));
    book.images = std::mem::take(&mut res.images);
    book.toc = toc;
    book.cover = cover;
    // página de capa (só a imagem) sai do texto: a capa vai à parte
    if let Some(first) = book.chapters.first() {
        let mut used = Vec::new();
        html::images_used(&first.blocks, &mut used);
        if !html::has_text(&first.blocks) && used.len() == 1 && (book.cover.is_none() || book.cover == Some(used[0])) {
            book.cover = Some(used[0]);
            book.chapters.remove(0);
        }
    }
    super::dropped_notes(&dropped, &mut book.notes);
    if book.chapters.is_empty() {
        return Err("O EPUB não tem texto para converter.".into());
    }
    book.finish();
    Ok(book)
}

// ------------------------------------------------------------------ escrita

fn valid_date(d: &str) -> Option<String> {
    let d = d.trim();
    let c: Vec<char> = d.chars().collect();
    let ok = |n: usize| c.len() >= n && c[..n].iter().enumerate().all(|(i, ch)| if i == 4 || i == 7 { *ch == '-' } else { ch.is_ascii_digit() });
    if ok(10) {
        Some(d[..10].to_string())
    } else if ok(7) {
        Some(d[..7].to_string())
    } else if ok(4) {
        Some(d[..4].to_string())
    } else {
        None
    }
}

fn lang_of(b: &Book) -> String {
    let l = b.meta.language.trim();
    let ok = !l.is_empty() && l.len() <= 35 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        l.to_string()
    } else {
        "und".into()
    }
}

fn nested<F: Fn(&TocEntry) -> String>(toc: &[TocEntry], open: &str, close: &str, item: F) -> String {
    let mut out = String::new();
    let mut cur: i32 = -1;
    for e in toc {
        let d = e.depth as i32;
        if d > cur {
            out.push_str(open);
        } else {
            out.push_str("</li>\n");
            while cur > d {
                out.push_str(close);
                out.push_str("</li>\n");
                cur -= 1;
            }
        }
        out.push_str("<li>");
        out.push_str(&item(e));
        cur = d;
    }
    if cur >= 0 {
        out.push_str("</li>\n");
        while cur > 0 {
            out.push_str(close);
            out.push_str("</li>\n");
            cur -= 1;
        }
        out.push_str(close);
    }
    out
}

/// Grava o livro em EPUB 3.
pub fn write(book: &Book) -> Result<Vec<u8>> {
    let esc = html::esc;
    let lang = lang_of(book);
    let ident = if book.meta.identifier.trim().is_empty() { content_uuid(book) } else { book.meta.identifier.trim().to_string() };
    let files: Vec<String> = (0..book.chapters.len()).map(|i| format!("cap{:03}.xhtml", i + 1)).collect();
    // onde está cada id
    let mut file_of: HashMap<String, usize> = HashMap::new();
    for (i, c) in book.chapters.iter().enumerate() {
        file_of.insert(c.id.clone(), i);
        let mut v = Vec::new();
        html::ids(&c.blocks, &mut v);
        for id in v {
            file_of.entry(id).or_insert(i);
        }
    }
    // imagens usadas (e a capa)
    let mut used: Vec<usize> = Vec::new();
    for c in &book.chapters {
        html::images_used(&c.blocks, &mut used);
    }
    if let Some(c) = book.cover {
        used.push(c);
    }
    let used: Vec<usize> = {
        let mut s = HashSet::new();
        used.into_iter().filter(|i| *i < book.images.len() && s.insert(*i)).collect()
    };
    let img_name = |i: usize| format!("img{:03}.{}", i + 1, book.images[i].kind.ext());

    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    out.push((
        "META-INF/container.xml".into(),
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n<rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles>\n</container>\n".to_vec(),
    ));
    let head = |title: &str, css: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{lang}\" lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"{css}\"/>\n</head>\n",
            esc(title)
        )
    };
    for (i, c) in book.chapters.iter().enumerate() {
        let href = |id: &str| -> String {
            match file_of.get(id) {
                Some(&f) if f == i => format!("#{}", pct_encode(id)),
                Some(&f) => format!("{}#{}", files[f], pct_encode(id)),
                None => "#".into(),
            }
        };
        let src = |k: usize| -> String {
            if k < book.images.len() {
                format!("../imagens/{}", img_name(k))
            } else {
                String::new()
            }
        };
        let mut w = html::Writer::new(html::Mode::Epub, &href, &src);
        w.out.push_str(&head(&c.title, "../estilo.css"));
        w.out.push_str(&format!("<body>\n<section id=\"{}\" epub:type=\"chapter\">\n", esc(&c.id)));
        w.blocks(&c.blocks);
        w.out.push_str("</section>\n</body>\n</html>\n");
        out.push((format!("OEBPS/texto/{}", files[i]), w.out.into_bytes()));
    }
    if let Some(c) = book.cover {
        let im = &book.images[c];
        let mut s = head("Capa", "estilo.css");
        s.push_str(&format!(
            "<body>\n<section epub:type=\"cover\" class=\"capa\">\n<img src=\"imagens/{}\" alt=\"Capa\" style=\"max-height:98vh\" width=\"{}\" height=\"{}\"/>\n</section>\n</body>\n</html>\n",
            img_name(c),
            im.w,
            im.h
        ));
        out.push(("OEBPS/capa.xhtml".into(), s.into_bytes()));
    }
    // sumário (nav)
    let toc_href = |e: &TocEntry| -> String {
        match file_of.get(&e.target) {
            Some(&f) if book.chapters[f].id == e.target => format!("texto/{}", files[f]),
            Some(&f) => format!("texto/{}#{}", files[f], pct_encode(&e.target)),
            None => format!("texto/{}", files[0]),
        }
    };
    let mut nav = head("Sumário", "estilo.css");
    nav.push_str("<body>\n<nav epub:type=\"toc\" id=\"toc\">\n<h1>Sumário</h1>\n");
    nav.push_str(&nested(&book.toc, "\n<ol>\n", "</ol>\n", |e| format!("<a href=\"{}\">{}</a>", esc(&toc_href(e)), esc(&e.title))));
    nav.push_str("</nav>\n<nav epub:type=\"landmarks\" hidden=\"hidden\">\n<ol>\n");
    if book.cover.is_some() {
        nav.push_str("<li><a epub:type=\"cover\" href=\"capa.xhtml\">Capa</a></li>\n");
    }
    nav.push_str(&format!("<li><a epub:type=\"bodymatter\" href=\"texto/{}\">Início</a></li>\n</ol>\n</nav>\n</body>\n</html>\n", files[0]));
    out.push(("OEBPS/nav.xhtml".into(), nav.into_bytes()));
    // NCX
    let mut order = 0;
    let depth = book.toc.iter().map(|t| t.depth as usize + 1).max().unwrap_or(1);
    let mut ncx = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\" xml:lang=\"{lang}\">\n<head>\n<meta name=\"dtb:uid\" content=\"{}\"/>\n<meta name=\"dtb:depth\" content=\"{depth}\"/>\n<meta name=\"dtb:totalPageCount\" content=\"0\"/>\n<meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n</head>\n<docTitle><text>{}</text></docTitle>\n<navMap>\n",
        esc(&ident),
        esc(&book.meta.title)
    );
    {
        let mut cur: i32 = -1;
        for e in &book.toc {
            let d = e.depth as i32;
            if d <= cur {
                for _ in d..=cur {
                    ncx.push_str("</navPoint>\n");
                }
            }
            order += 1;
            ncx.push_str(&format!(
                "<navPoint id=\"np{order}\" playOrder=\"{order}\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/>\n",
                esc(&e.title),
                esc(&toc_href(e))
            ));
            cur = d;
        }
        for _ in 0..=cur {
            ncx.push_str("</navPoint>\n");
        }
    }
    ncx.push_str("</navMap>\n</ncx>\n");
    out.push(("OEBPS/toc.ncx".into(), ncx.into_bytes()));
    out.push(("OEBPS/estilo.css".into(), CSS.as_bytes().to_vec()));
    for &i in &used {
        out.push((format!("OEBPS/imagens/{}", img_name(i)), book.images[i].data.clone()));
    }
    // pacote
    let m = &book.meta;
    let mut opf = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"bookid\" xml:lang=\"{lang}\">\n<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n<dc:identifier id=\"bookid\">{}</dc:identifier>\n<dc:title>{}</dc:title>\n<dc:language>{lang}</dc:language>\n",
        esc(&ident),
        esc(&m.title)
    );
    for (k, a) in m.authors.iter().enumerate() {
        opf.push_str(&format!("<dc:creator id=\"autor{}\">{}</dc:creator>\n", k + 1, esc(a)));
    }
    if !m.publisher.is_empty() {
        opf.push_str(&format!("<dc:publisher>{}</dc:publisher>\n", esc(&m.publisher)));
    }
    if !m.description.is_empty() {
        opf.push_str(&format!("<dc:description>{}</dc:description>\n", esc(&m.description)));
    }
    if let Some(d) = valid_date(&m.date) {
        opf.push_str(&format!("<dc:date>{d}</dc:date>\n"));
    }
    for s in &m.subjects {
        opf.push_str(&format!("<dc:subject>{}</dc:subject>\n", esc(s)));
    }
    opf.push_str(&format!("<meta property=\"dcterms:modified\">{}</meta>\n", now_utc()));
    if let Some(c) = book.cover {
        opf.push_str(&format!("<meta name=\"cover\" content=\"img{:03}\"/>\n", c + 1));
    }
    opf.push_str("</metadata>\n<manifest>\n<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n<item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n<item id=\"estilo\" href=\"estilo.css\" media-type=\"text/css\"/>\n");
    if book.cover.is_some() {
        opf.push_str("<item id=\"capa\" href=\"capa.xhtml\" media-type=\"application/xhtml+xml\"/>\n");
    }
    for f in &files {
        let id = f.trim_end_matches(".xhtml");
        opf.push_str(&format!("<item id=\"{id}\" href=\"texto/{f}\" media-type=\"application/xhtml+xml\"/>\n"));
    }
    for &i in &used {
        let prop = if book.cover == Some(i) { " properties=\"cover-image\"" } else { "" };
        opf.push_str(&format!("<item id=\"img{:03}\" href=\"imagens/{}\" media-type=\"{}\"{prop}/>\n", i + 1, img_name(i), book.images[i].kind.mime()));
    }
    opf.push_str("</manifest>\n<spine toc=\"ncx\">\n");
    if book.cover.is_some() {
        opf.push_str("<itemref idref=\"capa\"/>\n");
    }
    for f in &files {
        opf.push_str(&format!("<itemref idref=\"{}\"/>\n", f.trim_end_matches(".xhtml")));
    }
    opf.push_str("</spine>\n");
    if book.cover.is_some() {
        opf.push_str("<guide><reference type=\"cover\" title=\"Capa\" href=\"capa.xhtml\"/></guide>\n");
    }
    opf.push_str("</package>\n");
    out.insert(1, ("OEBPS/content.opf".into(), opf.into_bytes()));
    let refs: Vec<(&str, &[u8])> = out.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    doc::zip_files(&refs, Some(("mimetype", b"application/epub+zip")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(resolve("OEBPS/text/a.xhtml", "../img/x%20y.jpg#k"), Some(("OEBPS/img/x y.jpg".into(), Some("k".into()))));
        assert_eq!(resolve("OEBPS/a.xhtml", "#f"), Some(("OEBPS/a.xhtml".into(), Some("f".into()))));
        assert_eq!(resolve("a.xhtml", "http://x"), None);
        assert_eq!(resolve("a/b.xhtml", "../../../etc/passwd"), Some(("etc/passwd".into(), None)));
        assert_eq!(valid_date("2010-05-01T00:00:00+00:00").as_deref(), Some("2010-05-01"));
        assert_eq!(valid_date("maio"), None);
    }
}
