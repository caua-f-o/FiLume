//! Documento de texto simples (títulos, parágrafos, listas, citações, código,
//! tabelas e links) usado para converter Markdown, TXT e HTML entre si e para
//! DOCX, RTF e PDF. Nada é buscado fora do arquivo: só entram as imagens que já
//! estão dentro dele (`data:`); as outras viram o texto alternativo, sem acesso
//! à rede nem a outros arquivos.

use std::fmt::Write as _;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<String>,
}

impl Span {
    pub fn plain(t: &str) -> Span {
        Span { text: t.to_string(), ..Default::default() }
    }
    fn same_style(&self, o: &Span) -> bool {
        self.bold == o.bold && self.italic == o.italic && self.code == o.code && self.strike == o.strike && self.link == o.link
    }
}

/// Imagem embutida no texto (PNG ou JPEG já conferido).
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub data: Vec<u8>,
    pub jpeg: bool,
    pub w: u32,
    pub h: u32,
    pub alt: String,
}

impl Picture {
    /// De um endereço `data:image/png;base64,…`.
    pub fn from_uri(uri: &str, alt: &str) -> Option<Picture> {
        let (head, b64) = uri.trim().strip_prefix("data:")?.split_once(',')?;
        if !head.to_ascii_lowercase().ends_with(";base64") || b64.len() > 96 << 20 {
            return None;
        }
        let data = super::ebook::base64_decode(b64)?;
        let jpeg = data.starts_with(&[0xff, 0xd8]);
        if !jpeg && !data.starts_with(b"\x89PNG") {
            return None;
        }
        let f = if jpeg { image::ImageFormat::Jpeg } else { image::ImageFormat::Png };
        let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(&data), f).into_dimensions().ok()?;
        (w > 0 && h > 0 && w as u64 * h as u64 <= 120_000_000).then(|| Picture { data, jpeg, w, h, alt: alt.trim().to_string() })
    }
    pub fn uri(&self) -> String {
        format!("data:image/{};base64,{}", if self.jpeg { "jpeg" } else { "png" }, super::ebook::base64_encode(&self.data))
    }
    /// Tamanho em pontos (96 pixels por polegada) que cabe em `w` × `h`.
    pub fn fit(&self, w: f32, h: f32) -> (f32, f32) {
        let (a, b) = (self.w as f32 * 0.75, self.h as f32 * 0.75);
        let k = (w / a).min(h / b).min(1.0);
        (a * k, b * k)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Image(Picture),
    Heading(u8, Vec<Span>),
    Para(Vec<Span>),
    /// Item de lista. `list` identifica a lista (para recomeçar a numeração);
    /// `number` é o número do item nas listas numeradas.
    Item { list: u32, ordered: bool, number: u64, depth: u8, task: Option<bool>, spans: Vec<Span> },
    Quote(Vec<Span>),
    Code(String),
    /// Linhas de células; `header` = a primeira linha é cabeçalho.
    Table { rows: Vec<Vec<Vec<Span>>>, header: bool },
    Rule,
    PageBreak,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub title: String,
    pub blocks: Vec<Block>,
    /// Coisas que não puderam ser levadas (imagens...).
    pub notes: Vec<String>,
    /// Imagens que viraram texto.
    pub lost: usize,
}

pub fn spans_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Junta trechos vizinhos de mesmo estilo e tira trechos vazios.
fn tidy(spans: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(l) if l.same_style(&s) => l.text.push_str(&s.text),
            _ => out.push(s),
        }
    }
    out
}

fn trim_spans(mut spans: Vec<Span>) -> Vec<Span> {
    spans = tidy(spans);
    if let Some(f) = spans.first_mut() {
        f.text = f.text.trim_start_matches([' ', '\n']).to_string();
    }
    if let Some(l) = spans.last_mut() {
        l.text = l.text.trim_end_matches([' ', '\n']).to_string();
    }
    tidy(spans)
}

/// Links que podem ser seguidos (nada de `javascript:`, `file:`...).
pub fn safe_url(u: &str) -> Option<String> {
    let t = u.trim();
    let low = t.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("mailto:") {
        Some(t.to_string())
    } else {
        None
    }
}

// ------------------------------------------------------------------ leitores

/// Texto puro: parágrafos separados por linha em branco; quebras de linha mantidas.
pub fn from_txt(text: &str, title: &str) -> Doc {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            blocks.push(Block::Para(vec![Span::plain(&para.join("\n"))]));
            para.clear();
        }
    };
    for line in text.split('\n') {
        // form feed = quebra de página
        for (k, part) in line.split('\u{c}').enumerate() {
            if k > 0 {
                flush(&mut para, &mut blocks);
                blocks.push(Block::PageBreak);
            }
            if part.trim().is_empty() {
                if k == 0 {
                    flush(&mut para, &mut blocks);
                }
            } else {
                para.push(part.trim_end());
            }
        }
    }
    flush(&mut para, &mut blocks);
    Doc { title: title.to_string(), blocks, notes: Vec::new(), lost: 0 }
}

#[derive(Default)]
struct Inline {
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<Option<String>>,
    spans: Vec<Span>,
}

impl Inline {
    fn push(&mut self, t: &str, code: bool) {
        self.spans.push(Span {
            text: t.to_string(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.links.iter().rev().find_map(|l| l.clone()),
        });
    }
    fn take(&mut self) -> Vec<Span> {
        trim_spans(std::mem::take(&mut self.spans))
    }
}

/// Markdown (CommonMark com tabelas, riscado e listas de tarefas).
pub fn from_markdown(text: &str, title: &str) -> Doc {
    use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut doc = Doc { title: title.to_string(), ..Default::default() };
    let mut inl = Inline::default();
    // listas abertas: (ordenada, próximo número)
    let mut lists: Vec<(bool, u64)> = Vec::new();
    let mut list_id = 0u32;
    let mut item_open = false; // item cujo primeiro parágrafo ainda não saiu
    let mut task: Option<bool> = None;
    let mut heading: Option<u8> = None;
    let mut quote = 0u32;
    let mut code: Option<String> = None;
    let mut table: Option<(Vec<Vec<Vec<Span>>>, Vec<Vec<Span>>)> = None;
    let mut images = 0usize;
    let mut html: Option<String> = None;
    let mut meta = false;
    // imagem aberta: endereço e onde começa o texto alternativo
    let mut image: Option<(String, usize)> = None;
    // notas de rodapé vão para o fim, na ordem em que são citadas
    let mut notes: Vec<String> = Vec::new();
    let mut note: Option<(String, usize)> = None;
    let mut ends: Vec<(String, Vec<Block>)> = Vec::new();
    let mark = |notes: &mut Vec<String>, n: &str| {
        notes.iter().position(|x| x == n).unwrap_or_else(|| {
            notes.push(n.to_string());
            notes.len() - 1
        }) + 1
    };

    fn flush_item(doc: &mut Doc, inl: &mut Inline, lists: &mut [(bool, u64)], list_id: u32, task: &mut Option<bool>) {
        let spans = inl.take();
        let depth = lists.len().saturating_sub(1) as u8;
        if let Some(l) = lists.last_mut() {
            doc.blocks.push(Block::Item { list: list_id, ordered: l.0, number: l.1, depth, task: task.take(), spans });
            l.1 += 1;
        }
    }

    for ev in Parser::new_ext(text, opts) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => heading = Some(level as u8),
                Tag::BlockQuote(k) => {
                    use pulldown_cmark::BlockQuoteKind as K;
                    if item_open {
                        flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
                        item_open = false;
                    }
                    quote += 1;
                    let name = k.map(|k| match k {
                        K::Note => "Nota",
                        K::Tip => "Dica",
                        K::Important => "Importante",
                        K::Warning => "Atenção",
                        K::Caution => "Cuidado",
                    });
                    if let Some(n) = name {
                        doc.blocks.push(Block::Quote(vec![Span { bold: true, ..Span::plain(n) }]));
                    }
                }
                Tag::MetadataBlock(_) => meta = true,
                Tag::HtmlBlock => html = Some(String::new()),
                Tag::FootnoteDefinition(n) => note = Some((n.to_string(), doc.blocks.len())),
                Tag::CodeBlock(k) => {
                    let _ = matches!(k, CodeBlockKind::Fenced(_));
                    code = Some(String::new());
                }
                Tag::List(start) => {
                    if item_open {
                        flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
                        item_open = false;
                    }
                    if lists.is_empty() {
                        list_id += 1;
                    }
                    lists.push((start.is_some(), start.unwrap_or(1)));
                }
                Tag::Item => item_open = true,
                Tag::Table(_) => table = Some((Vec::new(), Vec::new())),
                Tag::TableHead | Tag::TableRow => {
                    if let Some(t) = table.as_mut() {
                        t.1.clear();
                    }
                }
                Tag::TableCell => {}
                Tag::Emphasis => inl.italic += 1,
                Tag::Strong => inl.bold += 1,
                Tag::Strikethrough => inl.strike += 1,
                Tag::Link { dest_url, .. } => inl.links.push(safe_url(&dest_url)),
                Tag::Image { dest_url, .. } => image = Some((dest_url.to_string(), inl.spans.len())),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    if item_open {
                        flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
                        item_open = false;
                    } else {
                        let s = inl.take();
                        if !s.is_empty() {
                            doc.blocks.push(if quote > 0 { Block::Quote(s) } else { Block::Para(s) });
                        }
                    }
                }
                TagEnd::Heading(_) => {
                    let s = inl.take();
                    doc.blocks.push(Block::Heading(heading.take().unwrap_or(1).clamp(1, 6), s));
                }
                TagEnd::BlockQuote(_) => quote = quote.saturating_sub(1),
                TagEnd::CodeBlock => {
                    if let Some(c) = code.take() {
                        doc.blocks.push(Block::Code(c.trim_end_matches('\n').to_string()));
                    }
                }
                TagEnd::Item => {
                    if item_open {
                        flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
                        item_open = false;
                    }
                }
                TagEnd::List(_) => {
                    lists.pop();
                }
                TagEnd::TableCell => {
                    let s = inl.take();
                    if let Some(t) = table.as_mut() {
                        t.1.push(s);
                    }
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    if let Some(t) = table.as_mut() {
                        let row = std::mem::take(&mut t.1);
                        t.0.push(row);
                    }
                }
                TagEnd::Table => {
                    if let Some((rows, _)) = table.take() {
                        doc.blocks.push(Block::Table { rows, header: true });
                    }
                }
                TagEnd::Emphasis => inl.italic = inl.italic.saturating_sub(1),
                TagEnd::Strong => inl.bold = inl.bold.saturating_sub(1),
                TagEnd::Strikethrough => inl.strike = inl.strike.saturating_sub(1),
                TagEnd::Link => {
                    inl.links.pop();
                }
                TagEnd::Image => {
                    if let Some((src, at)) = image.take() {
                        let alt = spans_text(&inl.spans.split_off(at.min(inl.spans.len())));
                        match Picture::from_uri(&src, &alt).filter(|_| table.is_none() && heading.is_none()) {
                            Some(p) => {
                                // a imagem fica sozinha; o texto antes dela sai primeiro
                                if item_open {
                                    flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
                                    item_open = false;
                                } else {
                                    let s = inl.take();
                                    if !s.is_empty() {
                                        doc.blocks.push(if quote > 0 { Block::Quote(s) } else { Block::Para(s) });
                                    }
                                }
                                doc.blocks.push(Block::Image(p));
                            }
                            None => {
                                images += 1;
                                inl.italic += 1;
                                inl.push(&format!("[imagem: {}]", alt.trim()), false);
                                inl.italic -= 1;
                            }
                        }
                    }
                }
                TagEnd::MetadataBlock(_) => meta = false,
                TagEnd::HtmlBlock => {
                    if let Some(h) = html.take() {
                        let part = from_html(&h, "");
                        images += part.lost;
                        // as listas do trecho não podem se misturar com as de fora
                        let base = list_id;
                        for mut b in part.blocks {
                            if let Block::Item { list, .. } = &mut b {
                                *list += base;
                                list_id = list_id.max(*list);
                            }
                            doc.blocks.push(b);
                        }
                    }
                }
                TagEnd::FootnoteDefinition => {
                    if let Some((n, at)) = note.take() {
                        ends.push((n, doc.blocks.split_off(at.min(doc.blocks.len()))));
                    }
                }
                _ => {}
            },
            Event::Text(_) if meta => {}
            Event::Text(t) => {
                if let Some(c) = code.as_mut() {
                    c.push_str(&t);
                } else {
                    inl.push(&t, false);
                }
            }
            Event::Code(t) => inl.push(&t, true),
            Event::SoftBreak => inl.push(" ", false),
            Event::HardBreak => inl.push("\n", false),
            Event::Rule => doc.blocks.push(Block::Rule),
            Event::TaskListMarker(done) => task = Some(done),
            Event::Html(t) => {
                if let Some(h) = html.as_mut() {
                    h.push_str(&t);
                }
            }
            Event::InlineHtml(t) => {
                let tag = t.trim_start_matches('<');
                let close = tag.starts_with('/');
                let tag = tag.trim_start_matches('/');
                let name: String = tag.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
                let step = |n: &mut u32| *n = if close { n.saturating_sub(1) } else { *n + 1 };
                match name.as_str() {
                    "br" => inl.push("\n", false),
                    "b" | "strong" => step(&mut inl.bold),
                    "i" | "em" => step(&mut inl.italic),
                    "s" | "del" | "strike" => step(&mut inl.strike),
                    "img" => {
                        let alt = attr(tag, "alt").unwrap_or_default();
                        match attr(tag, "src").and_then(|s| Picture::from_uri(&s, &alt)).filter(|_| table.is_none() && heading.is_none() && !item_open) {
                            Some(p) => {
                                let s = inl.take();
                                if !s.is_empty() {
                                    doc.blocks.push(if quote > 0 { Block::Quote(s) } else { Block::Para(s) });
                                }
                                doc.blocks.push(Block::Image(p));
                            }
                            None => {
                                images += 1;
                                inl.push(&format!("[imagem: {}]", alt.trim()), false);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::FootnoteReference(n) => {
                let k = mark(&mut notes, &n);
                inl.push(&format!("[{k}]"), false);
            }
            _ => {}
        }
    }
    if item_open {
        flush_item(&mut doc, &mut inl, &mut lists, list_id, &mut task);
    }
    if images > 0 {
        doc.notes.push(format!("{images} imagem(ns) viraram o texto alternativo (imagens de fora do arquivo não são buscadas)."));
    }
    // definição citada de dentro de outra nota também conta
    let mut ends: Vec<_> = ends.into_iter().map(|(n, b)| (mark(&mut notes, &n), b)).collect();
    ends.sort_by_key(|e| e.0);
    if !ends.is_empty() {
        doc.blocks.push(Block::Rule);
    }
    for (k, mut b) in ends {
        let tag = Span::plain(&format!("[{k}] "));
        match b.first_mut() {
            Some(Block::Para(s)) => s.insert(0, tag),
            _ => b.insert(0, Block::Para(vec![tag])),
        }
        doc.blocks.extend(b);
    }
    doc
}

// ------------------------------------------------------------------ HTML

pub fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let v = if let Some(h) = n.strip_prefix(['x', 'X']) { u32::from_str_radix(h, 16).ok()? } else { n.parse().ok()? };
        return char::from_u32(v).filter(|c| *c != '\0');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "shy" => '\u{ad}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "thinsp" => '\u{2009}',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        "iexcl" => '¡',
        "iquest" => '¿',
        "sup1" => '¹',
        "sup2" => '²',
        "sup3" => '³',
        "frac12" => '½',
        "frac14" => '¼',
        "frac34" => '¾',
        "para" => '¶',
        "dagger" => '†',
        "Dagger" => '‡',
        "prime" => '′',
        "Prime" => '″',
        "sbquo" => '‚',
        "bdquo" => '„',
        "minus" => '−',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "szlig" => 'ß',
        "aelig" => 'æ',
        "AElig" => 'Æ',
        "oslash" => 'ø',
        "Oslash" => 'Ø',
        "aring" => 'å',
        "Aring" => 'Å',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "deg" => '°',
        "ordf" => 'ª',
        "ordm" => 'º',
        "euro" => '€',
        "sect" => '§',
        "times" => '×',
        "divide" => '÷',
        _ => {
            // letras acentuadas: aacute, ccedil, atilde, ecirc, agrave, uuml...
            let b = name.chars().next().filter(|c| c.is_ascii_alphabetic())?;
            let mark = &name[1..];
            let table: &[(&str, &str, &str)] = &[
                ("acute", "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
                ("grave", "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
                ("circ", "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
                ("tilde", "anoANO", "ãñõÃÑÕ"),
                ("uml", "aeiouyAEIOU", "äëïöüÿÄËÏÖÜ"),
                ("cedil", "cC", "çÇ"),
            ];
            let (_, from, to) = table.iter().find(|(m, _, _)| *m == mark)?;
            let i = from.chars().position(|c| c == b)?;
            to.chars().nth(i)?
        }
    })
}

#[test]
fn entity_never_panics() {
    assert_eq!(unescape_html("&\u{fffd}cute; &aacute; &é;"), "&\u{fffd}cute; á &é;");
}

pub(crate) fn unescape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest[1..].find(';').filter(|&j| j <= 10).and_then(|j| entity(&rest[1..1 + j]).map(|c| (j, c))) {
            Some((j, c)) => {
                out.push(c);
                rest = &rest[j + 2..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(name) {
        let at = from + i;
        let before_ok = at > 0 && low.as_bytes()[at - 1].is_ascii_whitespace();
        let after = low[at + name.len()..].trim_start();
        if before_ok && after.starts_with('=') {
            let off = tag.len() - after.len() + 1;
            let v = tag[off..].trim_start();
            let val = if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
                v[1..].split(q).next().unwrap_or("")
            } else {
                v.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("")
            };
            return Some(unescape_html(val));
        }
        from = at + name.len();
    }
    None
}

/// HTML: títulos, parágrafos, negrito/itálico, links, listas, citações, código
/// e tabelas. Scripts, estilos e imagens são ignorados.
pub fn from_html(src: &str, title: &str) -> Doc {
    let mut doc = Doc { title: title.to_string(), ..Default::default() };
    let mut inl = Inline::default();
    let mut lists: Vec<(bool, u64)> = Vec::new();
    let mut list_id = 0u32;
    let mut in_item = false;
    let mut heading: Option<u8> = None;
    let mut quote = 0u32;
    let mut pre: Option<String> = None;
    let mut code = 0u32;
    let mut tables: Vec<(Vec<Vec<Vec<Span>>>, Vec<Vec<Span>>, bool)> = Vec::new();
    let mut in_title = false;
    let mut page_title = String::new();
    let mut images = 0usize;

    // fecha o bloco de texto atual
    fn flush(doc: &mut Doc, inl: &mut Inline, heading: &mut Option<u8>, quote: u32, lists: &mut [(bool, u64)], list_id: u32, in_item: &mut bool, tables: &mut [(Vec<Vec<Vec<Span>>>, Vec<Vec<Span>>, bool)]) {
        if !tables.is_empty() {
            return; // dentro de célula: o texto fica na célula
        }
        let s = inl.take();
        if s.is_empty() {
            return;
        }
        if let Some(h) = heading.take() {
            doc.blocks.push(Block::Heading(h, s));
        } else if *in_item {
            let depth = lists.len().saturating_sub(1) as u8;
            if let Some(l) = lists.last_mut() {
                doc.blocks.push(Block::Item { list: list_id, ordered: l.0, number: l.1, depth, task: None, spans: s });
                l.1 += 1;
            } else {
                doc.blocks.push(Block::Para(s));
            }
            *in_item = false;
        } else if quote > 0 {
            doc.blocks.push(Block::Quote(s));
        } else {
            doc.blocks.push(Block::Para(s));
        }
    }

    let mut i = 0usize;
    let b = src.as_bytes();
    let mut skip_until: Option<&'static str> = None;
    while i < b.len() {
        if let Some(end) = skip_until {
            match src[i..].to_ascii_lowercase().find(end) {
                Some(j) => {
                    i += j + end.len();
                    i = src[i..].find('>').map(|k| i + k + 1).unwrap_or(b.len());
                }
                None => break,
            }
            skip_until = None;
            continue;
        }
        if b[i] != b'<' {
            let j = src[i..].find('<').map(|j| i + j).unwrap_or(b.len());
            let raw = unescape_html(&src[i..j]);
            if in_title {
                page_title.push_str(&raw);
            } else if let Some(p) = pre.as_mut() {
                p.push_str(&raw);
            } else {
                let mut t = String::new();
                let mut last_space = inl.spans.last().is_none_or(|s| s.text.ends_with([' ', '\n']));
                for c in raw.chars() {
                    if c.is_whitespace() && c != '\u{a0}' {
                        if !last_space {
                            t.push(' ');
                            last_space = true;
                        }
                    } else {
                        t.push(c);
                        last_space = false;
                    }
                }
                if !t.is_empty() {
                    inl.push(&t, code > 0);
                }
            }
            i = j;
            continue;
        }
        if src[i..].starts_with("<!--") {
            i = src[i..].find("-->").map(|j| i + j + 3).unwrap_or(b.len());
            continue;
        }
        let Some(close) = src[i..].find('>') else { break };
        let tag_src = &src[i + 1..i + close];
        i += close + 1;
        let end = tag_src.starts_with('/');
        let body = tag_src.trim_start_matches('/');
        let name: String = body.chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        let blockish = matches!(
            name.as_str(),
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "ul" | "ol" | "blockquote" | "pre" | "table" | "tr" | "hr" | "dl" | "dt" | "dd" | "figure" | "form"
        );
        if blockish && !(name == "tr" || name == "table") {
            flush(&mut doc, &mut inl, &mut heading, quote, &mut lists, list_id, &mut in_item, &mut tables);
        }
        match (name.as_str(), end) {
            ("script" | "style" | "noscript" | "template" | "svg" | "object" | "iframe", false) if !tag_src.ends_with('/') => {
                skip_until = Some(match name.as_str() {
                    "script" => "</script",
                    "style" => "</style",
                    "noscript" => "</noscript",
                    "template" => "</template",
                    "svg" => "</svg",
                    "object" => "</object",
                    _ => "</iframe",
                });
            }
            ("title", false) => in_title = true,
            ("title", true) => in_title = false,
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => heading = Some(name.as_bytes()[1] - b'0'),
            ("br", _) => inl.push("\n", false),
            ("hr", _) => doc.blocks.push(Block::Rule),
            ("b" | "strong", false) => inl.bold += 1,
            ("b" | "strong", true) => inl.bold = inl.bold.saturating_sub(1),
            ("i" | "em" | "cite", false) => inl.italic += 1,
            ("i" | "em" | "cite", true) => inl.italic = inl.italic.saturating_sub(1),
            ("s" | "del" | "strike", false) => inl.strike += 1,
            ("s" | "del" | "strike", true) => inl.strike = inl.strike.saturating_sub(1),
            ("code" | "kbd" | "tt", false) => code += 1,
            ("code" | "kbd" | "tt", true) => code = code.saturating_sub(1),
            ("a", false) => inl.links.push(attr(body, "href").and_then(|u| safe_url(&u))),
            ("a", true) => {
                inl.links.pop();
            }
            ("img", _) if tables.is_empty() && !in_item && heading.is_none() && attr(body, "src").is_some_and(|s| s.trim_start().starts_with("data:image/")) => {
                flush(&mut doc, &mut inl, &mut heading, quote, &mut lists, list_id, &mut in_item, &mut tables);
                match Picture::from_uri(&attr(body, "src").unwrap_or_default(), &attr(body, "alt").unwrap_or_default()) {
                    Some(p) => doc.blocks.push(Block::Image(p)),
                    None => images += 1,
                }
            }
            ("img", _) => {
                images += 1;
                if let Some(alt) = attr(body, "alt").filter(|a| !a.trim().is_empty()) {
                    inl.italic += 1;
                    inl.push(&format!("[imagem: {}]", alt.trim()), false);
                    inl.italic -= 1;
                }
            }
            ("ul" | "ol", false) => {
                if lists.is_empty() {
                    list_id += 1;
                }
                let start = attr(body, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                lists.push((name == "ol", start));
            }
            ("ul" | "ol", true) => {
                lists.pop();
            }
            ("li", false) => in_item = true,
            ("blockquote", false) => quote += 1,
            ("blockquote", true) => quote = quote.saturating_sub(1),
            ("pre", false) => pre = Some(String::new()),
            ("pre", true) => {
                if let Some(p) = pre.take() {
                    let p = p.strip_prefix('\n').unwrap_or(&p).trim_end().to_string();
                    if tables.is_empty() {
                        doc.blocks.push(Block::Code(p));
                    } else {
                        inl.push(&p, true);
                    }
                }
            }
            ("table", false) => {
                flush(&mut doc, &mut inl, &mut heading, quote, &mut lists, list_id, &mut in_item, &mut tables);
                tables.push((Vec::new(), Vec::new(), false));
            }
            ("table", true) => {
                if let Some((mut rows, row, header)) = tables.pop() {
                    if !row.is_empty() {
                        rows.push(row);
                    }
                    if tables.is_empty() {
                        if !rows.is_empty() {
                            doc.blocks.push(Block::Table { rows, header });
                        }
                    } else {
                        // tabela dentro de tabela: vira texto na célula de fora
                        let t: Vec<String> = rows.iter().map(|r| r.iter().map(|c| spans_text(c)).collect::<Vec<_>>().join(" | ")).collect();
                        inl.push(&t.join("\n"), false);
                    }
                }
            }
            ("tr", false) | ("tr", true) => {
                if let Some(t) = tables.last_mut() {
                    if !t.1.is_empty() {
                        let row = std::mem::take(&mut t.1);
                        t.0.push(row);
                    }
                }
            }
            ("td" | "th", false) => {
                if name == "th" {
                    if let Some(t) = tables.last_mut() {
                        if t.0.is_empty() {
                            t.2 = true;
                        }
                    }
                }
                inl.spans.clear();
            }
            ("td" | "th", true) => {
                let s = inl.take();
                if let Some(t) = tables.last_mut() {
                    t.1.push(s);
                }
            }
            _ => {}
        }
    }
    flush(&mut doc, &mut inl, &mut heading, quote, &mut lists, list_id, &mut in_item, &mut tables);
    let t = page_title.split_whitespace().collect::<Vec<_>>().join(" ");
    if !t.is_empty() {
        doc.title = t;
    }
    doc.lost = images;
    if images > 0 {
        doc.notes.push(format!("{images} imagem(ns) da página ficaram de fora (só o texto alternativo foi mantido)."));
    }
    doc
}

// ------------------------------------------------------------------ escritores de texto

fn list_marker(ordered: bool, number: u64, task: Option<bool>) -> String {
    let base = if ordered { format!("{number}.") } else { "•".to_string() };
    match task {
        Some(true) => format!("{base} [x]"),
        Some(false) => format!("{base} [ ]"),
        None => base,
    }
}

/// Texto puro. Tabelas com colunas alinhadas.
pub fn to_txt(doc: &Doc) -> String {
    let mut out = String::new();
    for b in &doc.blocks {
        match b {
            Block::Heading(_, s) | Block::Para(s) => {
                out += &spans_text(s);
                out += "\n\n";
            }
            Block::Item { ordered, number, depth, task, spans, .. } => {
                let _ = writeln!(out, "{}{} {}", "    ".repeat(*depth as usize), list_marker(*ordered, *number, *task), spans_text(spans).replace('\n', " "));
            }
            Block::Quote(s) => {
                for l in spans_text(s).lines() {
                    let _ = writeln!(out, "> {l}");
                }
                out.push('\n');
            }
            Block::Code(c) => {
                for l in c.lines() {
                    let _ = writeln!(out, "    {l}");
                }
                out.push('\n');
            }
            Block::Table { rows, .. } => {
                let grid: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| spans_text(c).replace('\n', " ")).collect()).collect();
                let ncol = grid.iter().map(|r| r.len()).max().unwrap_or(0);
                let widths: Vec<usize> = (0..ncol).map(|c| grid.iter().filter_map(|r| r.get(c)).map(|t| t.chars().count()).max().unwrap_or(0).min(40)).collect();
                for r in &grid {
                    let cells: Vec<String> = (0..ncol)
                        .map(|c| {
                            let t = r.get(c).map(|s| s.as_str()).unwrap_or("");
                            let pad = widths[c].saturating_sub(t.chars().count());
                            format!("{t}{}", " ".repeat(pad))
                        })
                        .collect();
                    out += cells.join("  ").trim_end();
                    out.push('\n');
                }
                out.push('\n');
            }
            Block::Image(p) => {
                let _ = write!(out, "[imagem: {}]\n\n", p.alt);
            }
            Block::Rule => out += "----------\n\n",
            Block::PageBreak => out.push('\u{c}'),
        }
    }
    // itens de lista seguidos de outro bloco: linha em branco
    let mut s = out.replace("\n\n\n", "\n\n");
    while s.ends_with("\n\n") {
        s.pop();
    }
    s
}

fn md_escape(t: &str, out: &mut String) {
    for (i, c) in t.chars().enumerate() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' => {
                out.push('\\');
                out.push(c);
            }
            '#' | '+' | '-' if i == 0 => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("  \n"),
            _ => out.push(c),
        }
    }
}

fn md_spans(spans: &[Span]) -> String {
    let mut out = String::new();
    for s in spans {
        let mut t = String::new();
        if s.code {
            let fence = if s.text.contains('`') { "`` " } else { "`" };
            let close = if s.text.contains('`') { " ``" } else { "`" };
            t = format!("{fence}{}{close}", s.text);
        } else {
            // espaços nas pontas ficam fora das marcas (senão o Markdown não as reconhece)
            let core = s.text.trim();
            let lead = &s.text[..s.text.len() - s.text.trim_start().len()];
            let trail = &s.text[s.text.trim_end().len()..];
            let mut inner = String::new();
            md_escape(core, &mut inner);
            if !core.is_empty() {
                if s.strike {
                    inner = format!("~~{inner}~~");
                }
                if s.italic {
                    inner = format!("*{inner}*");
                }
                if s.bold {
                    inner = format!("**{inner}**");
                }
            }
            t.push_str(lead);
            t.push_str(&inner);
            t.push_str(trail);
        }
        if let Some(u) = &s.link {
            t = format!("[{t}]({})", u.replace(' ', "%20").replace(')', "%29"));
        }
        out.push_str(&t);
    }
    out
}

pub fn to_markdown(doc: &Doc) -> String {
    let mut out = String::new();
    let mut prev_item = false;
    for b in &doc.blocks {
        let is_item = matches!(b, Block::Item { .. });
        if prev_item && !is_item {
            out.push('\n');
        }
        prev_item = is_item;
        match b {
            Block::Heading(l, s) => {
                let _ = write!(out, "{} {}\n\n", "#".repeat(*l as usize), md_spans(s).replace("  \n", " "));
            }
            Block::Para(s) => {
                out += &md_spans(s);
                out += "\n\n";
            }
            Block::Item { ordered, number, depth, task, spans, .. } => {
                let m = if *ordered { format!("{number}.") } else { "-".into() };
                let t = match task {
                    Some(true) => " [x]",
                    Some(false) => " [ ]",
                    None => "",
                };
                let _ = writeln!(out, "{}{m}{t} {}", "    ".repeat(*depth as usize), md_spans(spans).replace("  \n", " "));
            }
            Block::Quote(s) => {
                for l in md_spans(s).split("  \n") {
                    let _ = writeln!(out, "> {l}  ");
                }
                out.push('\n');
            }
            Block::Code(c) => {
                let fence = if c.contains("```") { "~~~~" } else { "```" };
                let _ = write!(out, "{fence}\n{c}\n{fence}\n\n");
            }
            Block::Table { rows, .. } => {
                let ncol = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
                for (i, r) in rows.iter().enumerate() {
                    out.push('|');
                    for c in 0..ncol {
                        let t = r.get(c).map(|s| md_spans(s).replace("  \n", " ")).unwrap_or_default();
                        let _ = write!(out, " {t} |");
                    }
                    out.push('\n');
                    if i == 0 {
                        out.push('|');
                        out += &" --- |".repeat(ncol);
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
            Block::Image(p) => {
                out += "![";
                md_escape(&p.alt, &mut out);
                let _ = write!(out, "]({})\n\n", p.uri());
            }
            Block::Rule | Block::PageBreak => out += "---\n\n",
        }
    }
    out.trim_end().to_string() + "\n"
}

pub fn html_escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn html_spans(spans: &[Span]) -> String {
    let mut out = String::new();
    for s in spans {
        let mut t = html_escape(&s.text).replace('\n', "<br>");
        if s.code {
            t = format!("<code>{t}</code>");
        }
        if s.strike {
            t = format!("<s>{t}</s>");
        }
        if s.italic {
            t = format!("<em>{t}</em>");
        }
        if s.bold {
            t = format!("<strong>{t}</strong>");
        }
        if let Some(u) = &s.link {
            t = format!("<a href=\"{}\">{t}</a>", html_escape(u));
        }
        out += &t;
    }
    out
}

pub fn to_html(doc: &Doc) -> String {
    let mut body = String::new();
    // pilha de listas abertas: (ordenada, profundidade)
    let mut open: Vec<bool> = Vec::new();
    let mut cur_list = 0u32;
    let close_all = |open: &mut Vec<bool>, body: &mut String| {
        while let Some(o) = open.pop() {
            body.push_str(if o { "</li></ol>\n" } else { "</li></ul>\n" });
        }
    };
    for b in &doc.blocks {
        if let Block::Item { list, ordered, number, depth, task, spans } = b {
            if *list != cur_list {
                close_all(&mut open, &mut body);
                cur_list = *list;
            }
            let want = *depth as usize + 1;
            while open.len() > want {
                let o = open.pop().unwrap();
                body.push_str(if o { "</li></ol>\n" } else { "</li></ul>\n" });
            }
            if open.len() == want {
                body.push_str("</li>\n");
            }
            while open.len() < want {
                if *ordered {
                    let _ = write!(body, "<ol start=\"{number}\">\n");
                } else {
                    body.push_str("<ul>\n");
                }
                open.push(*ordered);
            }
            let check = match task {
                Some(true) => "<input type=\"checkbox\" checked disabled> ",
                Some(false) => "<input type=\"checkbox\" disabled> ",
                None => "",
            };
            let _ = write!(body, "<li>{check}{}", html_spans(spans));
            continue;
        }
        close_all(&mut open, &mut body);
        cur_list = 0;
        match b {
            Block::Heading(l, s) => {
                let _ = writeln!(body, "<h{l}>{}</h{l}>", html_spans(s));
            }
            Block::Para(s) => {
                let _ = writeln!(body, "<p>{}</p>", html_spans(s));
            }
            Block::Quote(s) => {
                let _ = writeln!(body, "<blockquote><p>{}</p></blockquote>", html_spans(s));
            }
            Block::Code(c) => {
                let _ = writeln!(body, "<pre><code>{}</code></pre>", html_escape(c));
            }
            Block::Table { rows, header } => {
                body.push_str("<table>\n");
                for (i, r) in rows.iter().enumerate() {
                    let tag = if *header && i == 0 { "th" } else { "td" };
                    body.push_str("<tr>");
                    for c in r {
                        let _ = write!(body, "<{tag}>{}</{tag}>", html_spans(c));
                    }
                    body.push_str("</tr>\n");
                }
                body.push_str("</table>\n");
            }
            Block::Image(p) => {
                let _ = writeln!(body, "<p><img src=\"{}\" alt=\"{}\"></p>", p.uri(), html_escape(&p.alt));
            }
            Block::Rule => body.push_str("<hr>\n"),
            Block::PageBreak => body.push_str("<div style=\"break-after:page\"></div>\n"),
            Block::Item { .. } => {}
        }
    }
    close_all(&mut open, &mut body);
    format!(
        "<!DOCTYPE html>\n<html lang=\"pt-BR\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>\nbody{{font-family:Segoe UI,Helvetica,Arial,sans-serif;max-width:52em;margin:2em auto;padding:0 1em;line-height:1.5;color:#222}}\ntable{{border-collapse:collapse}}img{{max-width:100%;height:auto}}td,th{{border:1px solid #bbb;padding:.3em .6em;text-align:left;vertical-align:top}}th{{background:#f0f0f0}}\npre{{background:#f4f4f4;padding:.8em;overflow:auto}}code{{font-family:Consolas,monospace}}\nblockquote{{border-left:4px solid #ccc;margin-left:0;padding-left:1em;color:#555}}\n</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        html_escape(&doc.title)
    )
}

// ------------------------------------------------------------------ RTF

fn rtf_text(t: &str, out: &mut String) {
    for c in t.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\n' => out.push_str("\\line "),
            '\t' => out.push_str("\\tab "),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{}?", *u as i16);
                }
            }
        }
    }
}

fn rtf_spans(spans: &[Span], out: &mut String) {
    for s in spans {
        if let Some(u) = &s.link {
            out.push_str("{\\field{\\*\\fldinst HYPERLINK \"");
            rtf_text(&u.replace('"', "%22"), out);
            out.push_str("\"}{\\fldrslt {\\ul\\cf1 ");
        }
        out.push('{');
        let before = out.len();
        if s.bold {
            out.push_str("\\b");
        }
        if s.italic {
            out.push_str("\\i");
        }
        if s.strike {
            out.push_str("\\strike");
        }
        if s.code {
            out.push_str("\\f1");
        }
        // o espaço só termina uma palavra de controle; sem ela, viraria texto
        if out.len() > before {
            out.push(' ');
        }
        rtf_text(&s.text, out);
        out.push('}');
        if s.link.is_some() {
            out.push_str("}}}");
        }
    }
}

/// RTF (abre no Word e no WordPad).
pub fn to_rtf(doc: &Doc) -> String {
    let mut o = String::from("{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1\n{\\fonttbl{\\f0\\fswiss Calibri;}{\\f1\\fmodern Consolas;}}\n{\\colortbl;\\red5\\green99\\blue193;\\red90\\green90\\blue90;}\n\\paperw11906\\paperh16838\\margl1134\\margr1134\\margt1134\\margb1134\n");
    for b in &doc.blocks {
        match b {
            Block::Heading(l, s) => {
                let size = [36, 30, 26, 24, 22, 22][(*l as usize).clamp(1, 6) - 1];
                let _ = write!(o, "\\pard\\plain\\keepn\\sb240\\sa120\\b\\fs{size} ");
                rtf_spans(s, &mut o);
                o.push_str("\\par\n");
            }
            Block::Para(s) => {
                o.push_str("\\pard\\plain\\sa120\\fs22 ");
                rtf_spans(s, &mut o);
                o.push_str("\\par\n");
            }
            Block::Item { ordered, number, depth, task, spans, .. } => {
                let li = 360 * (*depth as i32 + 1);
                let _ = write!(o, "\\pard\\plain\\sa60\\fs22\\li{li}\\fi-360 ");
                rtf_text(&list_marker(*ordered, *number, *task), &mut o);
                o.push_str("\\tab ");
                rtf_spans(spans, &mut o);
                o.push_str("\\par\n");
            }
            Block::Quote(s) => {
                o.push_str("\\pard\\plain\\sa120\\li567\\fs22\\i\\cf2 ");
                rtf_spans(s, &mut o);
                o.push_str("\\par\n");
            }
            Block::Code(c) => {
                o.push_str("\\pard\\plain\\sa120\\f1\\fs19 ");
                rtf_text(c, &mut o);
                o.push_str("\\par\n");
            }
            Block::Table { rows, header } => {
                let ncol = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                let w = 9638 / ncol as i32;
                for (i, r) in rows.iter().enumerate() {
                    o.push_str("\\trowd\\trgaph70\\trleft0");
                    if *header && i == 0 {
                        o.push_str("\\trhdr");
                    }
                    for c in 0..ncol {
                        let _ = write!(o, "\\clbrdrt\\brdrs\\brdrw10\\clbrdrl\\brdrs\\brdrw10\\clbrdrb\\brdrs\\brdrw10\\clbrdrr\\brdrs\\brdrw10\\cellx{}", w * (c as i32 + 1));
                    }
                    o.push('\n');
                    for c in 0..ncol {
                        o.push_str("\\pard\\plain\\intbl\\fs20");
                        if *header && i == 0 {
                            o.push_str("\\b");
                        }
                        o.push(' ');
                        if let Some(cell) = r.get(c) {
                            rtf_spans(cell, &mut o);
                        }
                        o.push_str("\\cell\n");
                    }
                    o.push_str("\\row\n");
                }
                o.push_str("\\pard\\plain\\sa120\\par\n");
            }
            Block::Image(p) => {
                let (w, h) = p.fit(480.0, 680.0);
                let _ = write!(o, "\\pard\\plain\\sa120{{\\pict\\{}\\picw{}\\pich{}\\picwgoal{}\\pichgoal{}\n", if p.jpeg { "jpegblip" } else { "pngblip" }, p.w, p.h, (w * 20.0) as i32, (h * 20.0) as i32);
                for (i, b) in p.data.iter().enumerate() {
                    let _ = write!(o, "{b:02x}{}", if i % 64 == 63 { "\n" } else { "" });
                }
                o.push_str("}\\par\n");
            }
            Block::Rule => o.push_str("\\pard\\plain\\brdrb\\brdrs\\brdrw10\\brsp20\\sa120\\par\n"),
            Block::PageBreak => o.push_str("\\pard\\plain\\page\n"),
        }
    }
    o.push('}');
    o
}

// ------------------------------------------------------------------ DOCX

pub fn xml_escape(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            // caracteres de controle não são aceitos em XML 1.0
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            '\u{FFFE}' | '\u{FFFF}' => {}
            c => s.push(c),
        }
    }
    s
}

struct DocxCtx {
    links: Vec<String>,
    /// Por lista: numId e se cada nível é numerado.
    lists: Vec<(u32, [Option<bool>; 9], u64)>,
}

impl DocxCtx {
    fn link(&mut self, u: &str) -> String {
        let i = self.links.iter().position(|x| x == u).unwrap_or_else(|| {
            self.links.push(u.to_string());
            self.links.len() - 1
        });
        format!("rIdL{}", i + 1)
    }
}

fn docx_runs(spans: &[Span], ctx: &mut DocxCtx, force_bold: bool, out: &mut String) {
    for s in spans {
        let mut rpr = String::new();
        if s.link.is_some() {
            rpr.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
        } else if s.code {
            rpr.push_str("<w:rStyle w:val=\"CodigoChar\"/>");
        }
        if s.bold || force_bold {
            rpr.push_str("<w:b/>");
        }
        if s.italic {
            rpr.push_str("<w:i/>");
        }
        if s.strike {
            rpr.push_str("<w:strike/>");
        }
        let mut runs = String::new();
        for (k, line) in s.text.split('\n').enumerate() {
            if k > 0 {
                let _ = write!(runs, "<w:r><w:rPr>{rpr}</w:rPr><w:br/></w:r>");
            }
            for (j, part) in line.split('\t').enumerate() {
                if j > 0 {
                    let _ = write!(runs, "<w:r><w:rPr>{rpr}</w:rPr><w:tab/></w:r>");
                }
                if !part.is_empty() {
                    let _ = write!(runs, "<w:r><w:rPr>{rpr}</w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>", xml_escape(part));
                }
            }
        }
        match &s.link {
            Some(u) => {
                let id = ctx.link(u);
                let _ = write!(out, "<w:hyperlink r:id=\"{id}\">{runs}</w:hyperlink>");
            }
            None => out.push_str(&runs),
        }
    }
}

fn docx_para(style: Option<&str>, extra_ppr: &str, spans: &[Span], ctx: &mut DocxCtx, bold: bool) -> String {
    let mut o = String::from("<w:p><w:pPr>");
    if let Some(s) = style {
        let _ = write!(o, "<w:pStyle w:val=\"{s}\"/>");
    }
    o.push_str(extra_ppr);
    o.push_str("</w:pPr>");
    docx_runs(spans, ctx, bold, &mut o);
    o.push_str("</w:p>");
    o
}

const W_NS: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"";

fn docx_styles() -> String {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles {W_NS}>");
    s.push_str("<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:eastAsia=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/><w:lang w:val=\"pt-BR\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"120\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>");
    s.push_str("<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>");
    for (i, sz) in [32, 26, 24, 22, 22, 22].iter().enumerate() {
        let n = i + 1;
        let _ = write!(
            s,
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{n}\"><w:name w:val=\"heading {n}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"{}\" w:after=\"80\"/><w:outlineLvl w:val=\"{i}\"/></w:pPr><w:rPr><w:b/><w:color w:val=\"1F3864\"/><w:sz w:val=\"{sz}\"/><w:szCs w:val=\"{sz}\"/>{}</w:rPr></w:style>",
            if n == 1 { 360 } else { 240 },
            if n >= 5 { "<w:i/>" } else { "" }
        );
    }
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:pBdr><w:left w:val=\"single\" w:sz=\"18\" w:space=\"8\" w:color=\"BFBFBF\"/></w:pBdr><w:ind w:left=\"567\"/></w:pPr><w:rPr><w:i/><w:color w:val=\"595959\"/></w:rPr></w:style>");
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Codigo\"><w:name w:val=\"Código\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:sz w:val=\"19\"/></w:rPr></w:style>");
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/><w:qFormat/><w:pPr><w:spacing w:after=\"40\"/><w:contextualSpacing/></w:pPr></w:style>");
    s.push_str("<w:style w:type=\"paragraph\" w:styleId=\"Linha\"><w:name w:val=\"Linha\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"A6A6A6\"/></w:pBdr></w:pPr></w:style>");
    s.push_str("<w:style w:type=\"character\" w:default=\"1\" w:styleId=\"DefaultParagraphFont\"><w:name w:val=\"Default Paragraph Font\"/><w:uiPriority w:val=\"1\"/><w:semiHidden/></w:style>");
    s.push_str("<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:rPr><w:color w:val=\"0563C1\"/><w:u w:val=\"single\"/></w:rPr></w:style>");
    s.push_str("<w:style w:type=\"character\" w:styleId=\"CodigoChar\"><w:name w:val=\"Código (trecho)\"/><w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/></w:rPr></w:style>");
    s.push_str("<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>");
    s.push_str("<w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:tblPr><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"A6A6A6\"/></w:tblBorders></w:tblPr></w:style>");
    s.push_str("</w:styles>");
    s
}

fn docx_numbering(ctx: &DocxCtx) -> String {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering {W_NS}>");
    let bullets = ["•", "◦", "▪"];
    for (id, levels, start) in &ctx.lists {
        let _ = write!(s, "<w:abstractNum w:abstractNumId=\"{id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>");
        for lvl in 0..9usize {
            let ordered = levels[lvl].unwrap_or(false);
            let left = 720 + 360 * lvl;
            if ordered {
                let st = if lvl == 0 { *start } else { 1 };
                let _ = write!(s, "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"{st}\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%{}.\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>", lvl + 1);
            } else {
                let _ = write!(s, "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>", bullets[lvl % 3]);
            }
        }
        s.push_str("</w:abstractNum>");
    }
    for (id, _, _) in &ctx.lists {
        let _ = write!(s, "<w:num w:numId=\"{id}\"><w:abstractNumId w:val=\"{id}\"/></w:num>");
    }
    s.push_str("</w:numbering>");
    s
}

/// Documento do Word (.docx), sem depender de nada externo.
pub fn to_docx(doc: &Doc) -> crate::Result<Vec<u8>> {
    let mut ctx = DocxCtx { links: Vec::new(), lists: Vec::new() };
    // uma definição de numeração por lista, com o tipo de cada nível
    for b in &doc.blocks {
        if let Block::Item { list, ordered, number, depth, .. } = b {
            let d = (*depth as usize).min(8);
            match ctx.lists.iter_mut().find(|l| l.0 == *list) {
                Some(l) => {
                    if l.1[d].is_none() {
                        l.1[d] = Some(*ordered);
                    }
                }
                None => {
                    let mut lv = [None; 9];
                    lv[d] = Some(*ordered);
                    ctx.lists.push((*list, lv, if d == 0 { *number } else { 1 }));
                }
            }
        }
    }
    let mut body = String::new();
    let mut pics: Vec<&Picture> = Vec::new();
    for b in &doc.blocks {
        match b {
            Block::Image(p) => {
                pics.push(p);
                let n = pics.len();
                // 1 ponto = 12700 EMU
                let (w, h) = p.fit(481.0, 680.0);
                let (w, h, alt) = ((w * 12700.0) as i64, (h * 12700.0) as i64, xml_escape(&p.alt));
                let _ = write!(body, "<w:p><w:r><w:drawing><wp:inline xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{w}\" cy=\"{h}\"/><wp:docPr id=\"{n}\" name=\"Imagem {n}\" descr=\"{alt}\"/><a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"Imagem {n}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" r:embed=\"rIdI{n}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{w}\" cy=\"{h}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>");
            }
            Block::Heading(l, s) => body += &docx_para(Some(&format!("Heading{}", l.clamp(&1, &6))), "", s, &mut ctx, false),
            Block::Para(s) => body += &docx_para(None, "", s, &mut ctx, false),
            Block::Item { list, depth, task, spans, .. } => {
                let mut sp = spans.clone();
                match task {
                    Some(true) => sp.insert(0, Span::plain("☒ ")),
                    Some(false) => sp.insert(0, Span::plain("☐ ")),
                    None => {}
                }
                let numpr = format!("<w:numPr><w:ilvl w:val=\"{}\"/><w:numId w:val=\"{list}\"/></w:numPr>", (*depth).min(8));
                body += &docx_para(Some("ListParagraph"), &numpr, &sp, &mut ctx, false);
            }
            Block::Quote(s) => body += &docx_para(Some("Quote"), "", s, &mut ctx, false),
            Block::Code(c) => {
                let lines: Vec<&str> = c.split('\n').collect();
                for (i, l) in lines.iter().enumerate() {
                    let last = if i + 1 == lines.len() { "<w:spacing w:after=\"120\"/>" } else { "" };
                    body += &docx_para(Some("Codigo"), last, &[Span::plain(l)], &mut ctx, false);
                }
            }
            Block::Table { rows, header } => {
                let ncol = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                let w = 9638 / ncol;
                body.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblLook w:val=\"04A0\" w:firstRow=\"1\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"0\" w:noVBand=\"1\"/></w:tblPr><w:tblGrid>");
                for _ in 0..ncol {
                    let _ = write!(body, "<w:gridCol w:w=\"{w}\"/>");
                }
                body.push_str("</w:tblGrid>");
                for (i, r) in rows.iter().enumerate() {
                    let head = *header && i == 0;
                    body.push_str("<w:tr>");
                    if head {
                        body.push_str("<w:trPr><w:tblHeader/></w:trPr>");
                    }
                    for c in 0..ncol {
                        let shade = if head { "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/>" } else { "" };
                        let _ = write!(body, "<w:tc><w:tcPr><w:tcW w:w=\"{w}\" w:type=\"dxa\"/>{shade}</w:tcPr>");
                        let empty = Vec::new();
                        body += &docx_para(None, "<w:spacing w:after=\"0\"/>", r.get(c).unwrap_or(&empty), &mut ctx, head);
                        body.push_str("</w:tc>");
                    }
                    body.push_str("</w:tr>");
                }
                body.push_str("</w:tbl><w:p/>");
            }
            Block::Rule => body.push_str("<w:p><w:pPr><w:pStyle w:val=\"Linha\"/></w:pPr></w:p>"),
            Block::PageBreak => body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>"),
        }
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document {W_NS}><w:body>{body}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
    );
    let mut rels = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rIdS\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/><Relationship Id=\"rIdN\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>");
    for (i, u) in ctx.links.iter().enumerate() {
        let _ = write!(rels, "<Relationship Id=\"rIdL{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>", i + 1, xml_escape(u));
    }
    let media: Vec<String> = pics.iter().enumerate().map(|(i, p)| format!("media/imagem{}.{}", i + 1, if p.jpeg { "jpeg" } else { "png" })).collect();
    for (i, m) in media.iter().enumerate() {
        let _ = write!(rels, "<Relationship Id=\"rIdI{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{m}\"/>", i + 1);
    }
    rels.push_str("</Relationships>");
    let core = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title><dc:creator>FiLume</dc:creator></cp:coreProperties>",
        xml_escape(&doc.title)
    );
    let files: Vec<(&str, String)> = vec![
        ("[Content_Types].xml", "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>".into()),
        ("_rels/.rels", "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".into()),
        ("docProps/core.xml", core),
        ("word/document.xml", document),
        ("word/styles.xml", docx_styles()),
        ("word/numbering.xml", docx_numbering(&ctx)),
        ("word/_rels/document.xml.rels", rels),
    ];
    let media: Vec<String> = media.iter().map(|m| format!("word/{m}")).collect();
    let mut files: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (*n, d.as_bytes())).collect();
    files.extend(media.iter().zip(&pics).map(|(m, p)| (m.as_str(), p.data.as_slice())));
    zip_files(&files, None)
}

/// Pacote ZIP (DOCX, ODS...). `stored_first`: arquivo gravado primeiro e sem
/// compressão (o `mimetype` do OpenDocument).
pub fn zip_files(files: &[(&str, &[u8])], stored_first: Option<(&str, &[u8])>) -> crate::Result<Vec<u8>> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let err = |e: zip::result::ZipError| format!("Falha ao montar o arquivo: {e}");
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let fixed = zip::DateTime::from_date_and_time(2024, 1, 1, 0, 0, 0).unwrap_or_default();
    if let Some((n, d)) = stored_first {
        z.start_file(n, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).last_modified_time(fixed)).map_err(err)?;
        z.write_all(d).map_err(|e| e.to_string())?;
    }
    for (n, d) in files {
        z.start_file(*n, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(fixed)).map_err(err)?;
        z.write_all(d).map_err(|e| e.to_string())?;
    }
    Ok(z.finish().map_err(err)?.into_inner())
}

/// Confere um pacote Office: abre o ZIP e lê cada XML até o fim.
pub fn check_package(data: &[u8], required: &[&str]) -> crate::Result<usize> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| format!("O arquivo gerado não abre: {e}"))?;
    for r in required {
        if z.by_name(r).is_err() {
            return Err(format!("O arquivo gerado está incompleto (falta {r})."));
        }
    }
    let mut elements = 0usize;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| e.to_string())?;
        if !f.name().ends_with(".xml") && !f.name().ends_with(".rels") {
            continue;
        }
        let mut s = String::new();
        f.read_to_string(&mut s).map_err(|e| e.to_string())?;
        let mut rd = quick_xml::Reader::from_str(&s);
        loop {
            match rd.read_event() {
                Ok(quick_xml::events::Event::Eof) => break,
                Ok(quick_xml::events::Event::Start(_)) | Ok(quick_xml::events::Event::Empty(_)) => elements += 1,
                Ok(_) => {}
                Err(e) => return Err(format!("O arquivo gerado tem XML inválido em {}: {e}", f.name())),
            }
        }
    }
    Ok(elements)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# Título\n\nTexto com **negrito**, *itálico*, `código` e [link](https://exemplo.com).\n\n- um\n- dois\n    1. a\n    2. b\n\n3. três\n4. quatro\n\n> citação\n\n```\nfn main() {}\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n---\n\n- [x] feito\n";

    #[test]
    fn markdown_model() {
        let d = from_markdown(MD, "t");
        assert!(matches!(&d.blocks[0], Block::Heading(1, s) if spans_text(s) == "Título"));
        let Block::Para(p) = &d.blocks[1] else { panic!("{:?}", d.blocks[1]) };
        assert!(p.iter().any(|s| s.bold && s.text == "negrito"));
        assert!(p.iter().any(|s| s.link.as_deref() == Some("https://exemplo.com")));
        let items: Vec<_> = d.blocks.iter().filter_map(|b| if let Block::Item { list, ordered, number, depth, .. } = b { Some((*list, *ordered, *number, *depth)) } else { None }).collect();
        assert_eq!(items[..6], [(1, false, 1, 0), (1, false, 2, 0), (1, true, 1, 1), (1, true, 2, 1), (2, true, 3, 0), (2, true, 4, 0)]);
        assert!(d.blocks.iter().any(|b| matches!(b, Block::Table { rows, .. } if rows.len() == 2)));
        assert!(d.blocks.iter().any(|b| matches!(b, Block::Item { task: Some(true), .. })));
        // volta: Markdown → modelo → Markdown → modelo dá o mesmo
        let again = from_markdown(&to_markdown(&d), "t");
        assert_eq!(again.blocks, d.blocks);
    }

    #[test]
    fn markdown_extras() {
        let png = {
            let mut v = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(1200, 400, image::Rgba([200, 0, 0, 128])).write_to(&mut v, image::ImageFormat::Png).unwrap();
            Picture { data: v.into_inner(), jpeg: false, w: 1200, h: 400, alt: "Foto (1)".into() }
        };
        let u = png.uri();
        let src = format!("---\ntitulo: x\n---\n\n# T\n\nantes ![Foto (1)]({u}) depois[^b]\n\n> [!WARNING]\n> não\n\n<div align=center>\n<img src=\"{u}\" alt=\"Foto (1)\"> <b>x</b>\n<ul><li>i</li></ul></div>\n\n- a<br>b\n\n[^b]: a nota\n\n![fora](x.png) ![ruim](data:image/png;base64,AAAA)\n");
        let d = from_markdown(&src, "t");
        let kind: Vec<String> = d.blocks.iter().map(|b| match b {
            Block::Image(p) => { assert_eq!(p, &png); "IMG".into() }
            Block::Heading(_, s) => format!("H {}", spans_text(s)),
            Block::Para(s) => spans_text(s),
            Block::Quote(s) => format!("> {}", spans_text(s)),
            Block::Item { list, spans, .. } => format!("{list}- {}", spans_text(spans)),
            Block::Rule => "---".into(),
            b => format!("{b:?}"),
        }).collect();
        assert_eq!(kind, ["H T", "antes", "IMG", "depois[1]", "> Atenção", "> não", "IMG", "x", "1- i", "2- a\nb", "[imagem: fora] [imagem: ruim]", "---", "[1] a nota"]);
        assert!(d.notes.iter().any(|n| n.starts_with("2 imagem")));
        assert!(to_html(&d).matches(&u).count() == 2 && to_rtf(&d).contains("\\pngblip"));
        assert!(from_markdown(&to_markdown(&d), "t").blocks.contains(&Block::Image(png.clone())));
        check_package(&to_docx(&d).unwrap(), &["word/document.xml", "word/media/imagem1.png", "word/media/imagem2.png"]).unwrap();
        let (pdf, pages, _) = super::super::textpdf::render(&d, Default::default()).unwrap();
        assert_eq!(pages, 1);
        assert_eq!(pdf.windows(15).filter(|w| w == b"/Subtype /Image").count(), 1, "repetida, entra uma vez só");
    }

    #[test]
    fn html_model() {
        let h = "<html><head><title>Página</title><style>p{}</style><script>alert(1)</script></head><body><h2>Sub&iacute;tulo</h2><p>Um <b>dois</b> <a href=\"javascript:x\">mau</a> <a href='https://a.b'>bom</a></p><ul><li>x</li><li>y<ol><li>z</li></ol></li></ul><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table><pre>  a\n  b</pre></body></html>";
        let d = from_html(h, "x");
        assert_eq!(d.title, "Página");
        assert!(matches!(&d.blocks[0], Block::Heading(2, s) if spans_text(s) == "Subítulo"));
        let Block::Para(p) = &d.blocks[1] else { panic!() };
        assert!(p.iter().all(|s| s.link.as_deref() != Some("javascript:x")));
        assert!(p.iter().any(|s| s.link.as_deref() == Some("https://a.b")));
        assert!(!spans_text(p).contains("alert"));
        assert!(d.blocks.iter().any(|b| matches!(b, Block::Item { depth: 1, ordered: true, .. })));
        assert!(d.blocks.iter().any(|b| matches!(b, Block::Table { header: true, rows } if rows.len() == 2)));
        assert!(d.blocks.iter().any(|b| matches!(b, Block::Code(c) if c == "  a\n  b")));
    }

    #[test]
    fn docx_is_valid() {
        let d = from_markdown(MD, "Teste & <x>");
        let data = to_docx(&d).unwrap();
        let n = check_package(&data, &["word/document.xml", "word/styles.xml", "[Content_Types].xml"]).unwrap();
        assert!(n > 50);
        let rtf = to_rtf(&d);
        assert!(rtf.starts_with("{\\rtf1") && rtf.ends_with('}'));
        assert_eq!(rtf.matches('{').count() - rtf.matches("\\{").count(), rtf.matches('}').count() - rtf.matches("\\}").count());
        let html = to_html(&d);
        assert!(html.contains("<ol start=\"3\">") && html.contains("Teste &amp; &lt;x&gt;"));
        let txt = to_txt(&from_txt("a\nb\n\n\nc\u{c}d", "t"));
        assert_eq!(txt, "a\nb\n\nc\n\n\u{c}d\n");
    }
}
