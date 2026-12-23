//! Markdown → folhas prontas para desenhar em `read`: a árvore vira uma lista
//! plana (parágrafo, trecho de código, linha de tabela…) em que cada folha
//! sabe seu recuo, seu marcador e a linha do arquivo de onde veio. Plana, a
//! tela só mede o que aparece, e um arquivo enorme custa o mesmo que um pequeno.

use crate::hl::Highlighter;
use crate::lang::{self, Class};
use filume_core::convert::doc::{entity, safe_url};
use filume_ui::icons;
use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ropey::Rope;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// Acima disto a leitura não é montada.
pub const MAX: usize = 16 << 20;
/// Folhas compridas demais são cortadas: só o pedaço visível é diagramado.
const CODE_LINES: usize = 60;
const TEXT_CHARS: usize = 6000;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub small: bool,
    /// Ícone e nome no lugar de uma imagem que não é mostrada.
    pub chip: bool,
    /// Título de aviso (nota, dica…).
    pub accent: Option<Quote>,
}

#[derive(Clone, PartialEq, Hash, Debug)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub link: Option<Arc<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Quote {
    Plain,
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pad {
    /// Barra ao lado: o número identifica a citação, para a barra não ter furos.
    Quote(u32, Quote),
    Item,
}

#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Marker {
    Bullet(u8),
    Number(String),
    /// Feita ou não, e onde está o `[ ]` no arquivo (em bytes).
    Task(bool, usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Side {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Default, Debug)]
pub struct Table {
    pub sides: Vec<Side>,
    /// As células mais largas de cada coluna: bastam para medir a tabela.
    pub widest: Vec<Vec<Vec<Span>>>,
    pub hash: u64,
}

#[derive(Debug)]
pub enum Body {
    /// `level` 0 é parágrafo; 1 a 6, título.
    Text { level: u8, spans: Vec<Span> },
    Code { text: String, classes: Vec<(usize, Class)>, first: bool, last: bool, lang: String, whole: Arc<str> },
    Row { table: Arc<Table>, cells: Vec<Vec<Span>>, head: bool, last: bool },
    Rule,
    Image { src: String, alt: String, link: Option<Arc<str>> },
}

#[derive(Debug)]
pub struct Leaf {
    pub body: Body,
    pub pads: Vec<Pad>,
    pub marker: Option<Marker>,
    /// Espaço antes, em alturas de letra.
    pub gap: f32,
    /// Linha do arquivo, a partir de 0.
    pub line: usize,
    /// Trecho em `Page::plain`, em caracteres.
    pub plain: Range<usize>,
    pub hash: u64,
}

impl Leaf {
    /// Textos da folha, na ordem em que aparecem em `Page::plain`.
    pub fn parts(&self) -> Vec<&[Span]> {
        match &self.body {
            Body::Text { spans, .. } => vec![spans],
            Body::Row { cells, .. } => cells.iter().map(|c| c.as_slice()).collect(),
            _ => vec![],
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Head {
    pub level: u8,
    pub text: String,
    pub leaf: usize,
}

#[derive(Default, Debug)]
pub struct Page {
    pub leaves: Vec<Leaf>,
    /// O que se lê na tela: serve para localizar, selecionar e copiar.
    pub plain: Rope,
    pub heads: Vec<Head>,
    pub anchors: HashMap<String, usize>,
    pub words: usize,
}

/// Tira do texto copiado os ícones, que só existem na nossa fonte.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !('\u{e000}'..='\u{f8ff}').contains(c)).collect()
}

pub fn text_of(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Âncora de um título, como no GitHub.
fn slug(s: &str) -> String {
    clean(s).trim().to_lowercase().chars().filter_map(|c| if c == ' ' { Some('-') } else { (c.is_alphanumeric() || c == '-' || c == '_').then_some(c) }).collect()
}

fn lines_of(text: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut v = vec![0];
    for (i, c) in b.iter().enumerate() {
        if *c == b'\n' || *c == b'\r' && b.get(i + 1) != Some(&b'\n') {
            v.push(i + 1);
        }
    }
    v
}

#[derive(Default)]
struct Html {
    bold: u32,
    italic: u32,
    strike: u32,
    code: u32,
    small: u32,
    link: Vec<Option<Arc<str>>>,
}

#[derive(Default)]
struct Build {
    page: Page,
    plain: String,
    chars: usize,
    lines: Vec<usize>,
    line: usize,
    pads: Vec<Pad>,
    lists: Vec<Option<u64>>,
    marker: Option<Marker>,
    /// O último item já teve parágrafo próprio (lista espaçada)?
    loose: bool,
    /// Primeiro item de uma lista.
    fresh: bool,
    spans: Vec<Span>,
    level: u8,
    st: Html,
    html: Html,
    links: Vec<Option<Arc<str>>>,
    quotes: u32,
    notes: Vec<String>,
    /// Célula aberta: quebras de bloco não valem dentro dela.
    cell: bool,
    /// Imagem aberta: destino e o texto alternativo que vai chegando.
    image: Option<(String, String)>,
    ids: Vec<String>,
}

impl Build {
    fn at(&mut self, byte: usize) {
        self.line = self.lines.partition_point(|l| *l <= byte).saturating_sub(1);
    }

    fn style(&self) -> Style {
        let (a, b) = (&self.st, &self.html);
        Style { bold: a.bold + b.bold > 0, italic: a.italic + b.italic > 0, strike: a.strike + b.strike > 0, code: b.code > 0, small: b.small > 0, ..Default::default() }
    }
    fn link(&self) -> Option<Arc<str>> {
        self.links.last().or(self.html.link.last()).cloned().flatten()
    }
    fn push(&mut self, t: &str, style: Style, link: Option<Arc<str>>) {
        if t.is_empty() {
            return;
        }
        match self.spans.last_mut() {
            Some(l) if l.style == style && l.link == link => l.text.push_str(t),
            _ => self.spans.push(Span { text: t.into(), style, link }),
        }
    }
    fn text(&mut self, t: &str) {
        if let Some(i) = &mut self.image {
            return i.1.push_str(t);
        }
        // recuo de código em listas e afins não vira espaço em dobro
        let t = if t.contains('\t') { t.replace('\t', " ") } else { t.to_string() };
        self.push(&t, self.style(), self.link());
    }

    /// Texto juntado até aqui, sem sobras nas pontas e com os endereços clicáveis.
    fn take(&mut self) -> Vec<Span> {
        let mut v = std::mem::take(&mut self.spans);
        while let Some(f) = v.first_mut() {
            f.text = f.text.trim_start_matches([' ', '\n']).into();
            if !f.text.is_empty() {
                break;
            }
            v.remove(0);
        }
        while let Some(l) = v.last_mut() {
            l.text = l.text.trim_end_matches([' ', '\n']).into();
            if !l.text.is_empty() {
                break;
            }
            v.pop();
        }
        v.into_iter().flat_map(linkify).collect()
    }

    fn leaf(&mut self, body: Body, gap: f32) {
        let gap = if self.page.leaves.is_empty() { 0.8 } else { gap };
        let mut h = DefaultHasher::new();
        // tudo que muda o desenho ou a altura
        match &body {
            Body::Text { level, spans } => (0, level, spans).hash(&mut h),
            Body::Code { text, first, last, lang, classes, .. } => (1, text, first, last, lang, classes.iter().map(|c| (c.0, c.1 as u8)).collect::<Vec<_>>()).hash(&mut h),
            Body::Row { table, cells, head, last } => (2, table.hash, cells, head, last).hash(&mut h),
            Body::Rule => 3.hash(&mut h),
            Body::Image { src, alt, link } => (4, src, alt, link).hash(&mut h),
        }
        self.pads.hash(&mut h);
        gap.to_bits().hash(&mut h);
        let marker = self.marker.take();
        match &marker {
            // a posição no arquivo muda a cada tecla e não muda o desenho
            Some(Marker::Task(on, _)) => (1, on).hash(&mut h),
            m => m.hash(&mut h),
        }
        let sep = if gap == 0.0 || self.pads.contains(&Pad::Item) && gap < 0.5 { "\n" } else { "\n\n" };
        let start = |b: &mut Build| {
            if !b.plain.is_empty() {
                b.plain.push_str(sep);
                b.chars += sep.len();
            }
            b.chars
        };
        let mut from = self.chars;
        match &body {
            Body::Text { spans, .. } => {
                from = start(self);
                self.add_plain(&text_of(spans));
            }
            Body::Row { cells, .. } => {
                from = start(self);
                for (i, c) in cells.iter().enumerate() {
                    self.add_plain(if i > 0 { "\t" } else { "" });
                    self.add_plain(&text_of(c));
                }
            }
            Body::Code { text, .. } => {
                from = start(self);
                self.add_plain(text);
            }
            Body::Rule | Body::Image { .. } => {}
        }
        let leaf = Leaf { body, pads: self.pads.clone(), marker, gap, line: self.line, plain: from..self.chars, hash: h.finish() };
        let n = self.page.leaves.len();
        for id in self.ids.drain(..) {
            self.page.anchors.entry(id).or_insert(n);
        }
        self.page.leaves.push(leaf);
    }
    fn add_plain(&mut self, s: &str) {
        self.plain.push_str(s);
        self.chars += s.chars().count();
    }

    fn gap(&mut self) -> f32 {
        let fresh = std::mem::take(&mut self.fresh);
        match self.page.leaves.last().map(|l| &l.body) {
            // o texto do aviso vem logo abaixo do título dele
            Some(Body::Text { spans, .. }) if spans.first().is_some_and(|s| s.style.accent.is_some()) => return 0.3,
            _ if self.marker.is_none() || fresh => return 0.85,
            Some(Body::Text { .. }) => {}
            _ => return 0.6,
        }
        if self.loose { 0.6 } else { 0.35 }
    }

    /// Fecha o parágrafo ou título em andamento.
    fn flush(&mut self) {
        if self.cell {
            return self.text(" ");
        }
        let level = std::mem::take(&mut self.level);
        let spans = self.take();
        if spans.is_empty() {
            return;
        }
        if level > 0 {
            let text = clean(&text_of(&spans)).replace('\n', " ").trim().to_string();
            let base = slug(&text);
            let mut id = base.clone();
            let mut n = 0;
            while self.page.anchors.contains_key(&id) {
                n += 1;
                id = format!("{base}-{n}");
            }
            self.ids.push(id);
            self.page.heads.push(Head { level, text, leaf: self.page.leaves.len() });
            return self.leaf(Body::Text { level, spans }, [1.9, 1.7, 1.45, 1.2, 1.1, 1.1][level as usize - 1]);
        }
        let mut gap = self.gap();
        for s in split(spans) {
            self.leaf(Body::Text { level, spans: s }, gap);
            gap = 0.0;
        }
    }

    fn code(&mut self, text: &str, name: &str, fenced: bool) {
        let text = text.strip_suffix('\n').unwrap_or(text);
        let gap = self.gap();
        let lang = lang::by_name(name);
        let classes = lang.map(|l| classes(l, text)).unwrap_or_default();
        let whole: Arc<str> = text.into();
        let line = self.line + fenced as usize;
        let lines: Vec<&str> = text.split('\n').collect();
        let (n, mut used) = (lines.len().div_ceil(CODE_LINES), 0);
        for (i, part) in lines.chunks(CODE_LINES).enumerate() {
            let t = part.join("\n");
            let len = t.chars().count();
            self.line = if i == 0 { line - fenced as usize } else { line + i * CODE_LINES };
            let c = runs(classes.get(used..used + len).unwrap_or(&[]));
            self.leaf(Body::Code { text: t, classes: c, first: i == 0, last: i + 1 == n, lang: name.to_string(), whole: whole.clone() }, if i == 0 { gap } else { 0.0 });
            used += len + 1;
        }
    }

    fn table(&mut self, sides: Vec<Side>, rows: Vec<(usize, Vec<Vec<Span>>)>, gap: f32) {
        let cols = sides.len().max(rows.iter().map(|r| r.1.len()).max().unwrap_or(0));
        let mut widest = Vec::new();
        for c in 0..cols {
            let mut v: Vec<(usize, &Vec<Span>)> = rows.iter().filter_map(|r| Some((r.1.get(c)?, 0))).map(|(s, _)| (s.iter().map(|s| s.text.width()).sum(), s)).collect();
            v.sort_by(|a, b| b.0.cmp(&a.0));
            widest.push(v.into_iter().take(3).map(|x| x.1.clone()).collect::<Vec<_>>());
        }
        let mut h = DefaultHasher::new();
        widest.hash(&mut h);
        sides.hash(&mut h);
        let table = Arc::new(Table { sides, widest, hash: h.finish() });
        let n = rows.len();
        for (i, (line, mut cells)) in rows.into_iter().enumerate() {
            self.line = line;
            cells.resize(cols, vec![]);
            self.leaf(Body::Row { table: table.clone(), cells, head: i == 0, last: i + 1 == n }, if i == 0 { gap } else { 0.0 });
        }
    }

    fn picture(&mut self, src: &str, alt: &str) {
        let link = self.link();
        let remote = src.contains("://") || src.starts_with("//") || src.starts_with("data:");
        if remote || self.cell || self.level > 0 {
            // nada é buscado na internet: fica o nome, que abre o endereço
            let name = if alt.trim().is_empty() { file_of(src) } else { alt.trim().to_string() };
            let link = link.or_else(|| safe_url(src).map(Arc::from)).or_else(|| (!remote).then(|| Arc::from(src)));
            return self.push(&format!("{}\u{a0}{name}", icons::IMAGE), Style { chip: true, ..self.style() }, link);
        }
        self.flush();
        self.leaf(Body::Image { src: src.into(), alt: alt.trim().into(), link }, 0.85);
    }

    /// O pouco de HTML que aparece em arquivos Markdown. Marcas desconhecidas
    /// somem e o texto delas fica; nada é executado.
    fn html(&mut self, s: &str, block: bool) {
        let mut i = 0;
        while i < s.len() {
            let rest = &s[i..];
            if rest.starts_with("<!--") {
                i += rest.find("-->").map_or(rest.len(), |e| e + 3);
                continue;
            }
            if let Some((tag, len)) = tag_at(rest) {
                i += len;
                let name = tag.name.as_str();
                if !tag.close && matches!(name, "script" | "style") {
                    let end = format!("</{name}");
                    i += s[i..].to_ascii_lowercase().find(&end).unwrap_or(s.len() - i);
                    continue;
                }
                self.tag(&tag);
                continue;
            }
            // um "<" solto é texto como outro qualquer
            let skip = rest.starts_with('<') as usize;
            let end = rest[skip..].find('<').map_or(rest.len(), |e| e + skip);
            let mut t = unescape(&rest[..end]);
            if block {
                let (a, b) = (t.starts_with(char::is_whitespace), t.ends_with(char::is_whitespace));
                let w = t.split_whitespace().collect::<Vec<_>>().join(" ");
                let after = self.spans.last().is_none_or(|s| s.text.ends_with([' ', '\n']));
                t = if w.is_empty() { if after { String::new() } else { " ".into() } } else { format!("{}{w}{}", if a && !after { " " } else { "" }, if b { " " } else { "" }) };
            }
            self.text(&t);
            i += end;
        }
    }

    fn tag(&mut self, t: &HtmlTag) {
        if let Some(id) = t.attr("id").or_else(|| t.attr("name").filter(|_| t.name == "a")) {
            self.ids.push(id);
        }
        let step = |n: &mut u32| *n = if t.close { n.saturating_sub(1) } else { *n + 1 };
        match t.name.as_str() {
            "b" | "strong" => step(&mut self.html.bold),
            "i" | "em" | "cite" | "var" => step(&mut self.html.italic),
            "s" | "del" | "strike" => step(&mut self.html.strike),
            "code" | "kbd" | "samp" | "tt" => step(&mut self.html.code),
            "sub" | "sup" | "small" => step(&mut self.html.small),
            "a" if t.close => {
                self.html.link.pop();
            }
            "a" => self.html.link.push(t.attr("href").map(Arc::from)),
            "br" => self.text("\n"),
            "img" => {
                if let Some(src) = t.attr("src") {
                    self.picture(&src, &t.attr("alt").unwrap_or_default());
                }
            }
            "hr" => {
                self.flush();
                self.leaf(Body::Rule, 1.0);
            }
            n if n.len() == 2 && n.starts_with('h') && (b'1'..=b'6').contains(&n.as_bytes()[1]) => {
                if t.close && self.level == 0 {
                    return;
                }
                if !t.close {
                    self.flush();
                }
                self.level = n.as_bytes()[1] - b'0';
                if t.close {
                    self.flush();
                }
            }
            "li" => {
                self.flush();
                if t.close {
                    if self.pads.last() == Some(&Pad::Item) && self.lists.is_empty() {
                        self.pads.pop();
                    }
                } else if self.lists.is_empty() {
                    self.marker = Some(Marker::Bullet(0));
                    self.pads.push(Pad::Item);
                }
            }
            "td" | "th" if t.close => self.text("   "),
            "summary" => {
                step(&mut self.html.bold);
                self.flush();
            }
            "p" | "div" | "center" | "section" | "details" | "ul" | "ol" | "table" | "tr" | "blockquote" | "pre" | "article" | "header" | "footer" | "figure" | "figcaption" => self.flush(),
            _ => {}
        }
    }
}

fn file_of(src: &str) -> String {
    let s = src.split(['?', '#']).next().unwrap_or(src);
    let s = if src.starts_with("data:") { "imagem" } else { s.trim_end_matches('/').rsplit('/').next().unwrap_or(s) };
    s.to_string()
}

struct HtmlTag {
    name: String,
    close: bool,
    attrs: Vec<(String, String)>,
}

impl HtmlTag {
    fn attr(&self, n: &str) -> Option<String> {
        self.attrs.iter().find(|a| a.0 == n).map(|a| a.1.clone())
    }
}

/// Imagens num trecho de HTML: onde está a marca, o tamanho dela, o endereço e
/// o texto alternativo.
pub fn images_in(s: &str) -> Vec<(usize, usize, (String, String))> {
    let (mut v, mut at) = (vec![], 0);
    while let Some(i) = s[at..].find('<') {
        at += i;
        match tag_at(&s[at..]) {
            Some((t, n)) => {
                if t.name == "img" && !t.close {
                    if let Some(src) = t.attr("src") {
                        v.push((at, n, (src, t.attr("alt").unwrap_or_default())));
                    }
                }
                at += n.max(1);
            }
            None => at += 1,
        }
    }
    v
}

/// Marca que começa em `s`, e o tamanho dela.
fn tag_at(s: &str) -> Option<(HtmlTag, usize)> {
    let b = s.as_bytes();
    let close = b.get(1) == Some(&b'/');
    let mut i = 1 + close as usize;
    if b.first() != Some(&b'<') || !b.get(i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'!' || *c == b'?') {
        return None;
    }
    let word = |mut i: usize| {
        while b.get(i).is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b'>' | b'=' | b'/' | b'"' | b'\'')) {
            i += 1;
        }
        i
    };
    let e = word(i);
    let mut t = HtmlTag { name: s[i..e].to_ascii_lowercase(), close, attrs: vec![] };
    i = e;
    loop {
        match b.get(i)? {
            b'>' => return Some((t, i + 1)),
            c if c.is_ascii_whitespace() || matches!(c, b'/' | b'=' | b'"' | b'\'') => i += 1,
            _ => {
                let e = word(i);
                let name = s[i..e].to_ascii_lowercase();
                i = e;
                let mut value = String::new();
                if b.get(i) == Some(&b'=') {
                    i += 1;
                    let (from, to) = match b.get(i)? {
                        q @ (b'"' | b'\'') => {
                            let to = i + 1 + s[i + 1..].find(*q as char)?;
                            (i + 1, to)
                        }
                        _ => (i, s[i..].find(|c: char| c.is_ascii_whitespace() || c == '>').map_or(s.len(), |n| i + n)),
                    };
                    value = unescape(&s[from..to]);
                    i = if b[i] == b'"' || b[i] == b'\'' { to + 1 } else { to };
                }
                t.attrs.push((name, value));
            }
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest.find(';').filter(|e| (2..12).contains(e)).and_then(|e| Some((entity(&rest[1..e])?, e))) {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// Endereços soltos no texto viram links, como no GitHub.
fn linkify(s: Span) -> Vec<Span> {
    if s.link.is_some() || s.style.code || !(s.text.contains("://") || s.text.contains("www.")) {
        return vec![s];
    }
    let mut out = Vec::new();
    let (mut from, mut at) = (0, 0);
    let t = &s.text;
    let piece = |a: usize, b: usize, link: Option<Arc<str>>| Span { text: t[a..b].into(), style: s.style, link };
    while let Some(i) = ["https://", "http://", "www."].iter().filter_map(|p| Some(at + t[at..].find(p)?)).min() {
        let ok = !t[..i].ends_with(|c: char| c.is_alphanumeric());
        let mut e = t[i..].find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '`')).map_or(t.len(), |n| i + n);
        // pontuação da frase não faz parte do endereço
        while let Some(c) = t[i..e].chars().last() {
            let u = &t[i..e];
            let extra = matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_') || c == ')' && u.matches(')').count() > u.matches('(').count() || c == ']' && !u.contains('[');
            if !extra {
                break;
            }
            e -= c.len_utf8();
        }
        let head = ["https://", "http://", "www."].iter().find(|p| t[i..].starts_with(**p)).map_or(4, |p| p.len());
        at = e.max(i + 4);
        if !ok || e <= i + head || !t[i + head..e].contains(|c: char| c.is_alphanumeric()) {
            at = at.min(t.len());
            continue;
        }
        if from < i {
            out.push(piece(from, i, None));
        }
        let url = if t[i..].starts_with("www.") { format!("https://{}", &t[i..e]) } else { t[i..e].to_string() };
        out.push(piece(i, e, Some(url.into())));
        (from, at) = (e, e);
    }
    if from < t.len() {
        out.push(piece(from, t.len(), None));
    }
    out
}

/// Parágrafo gigante em pedaços, sempre num espaço ou quebra.
fn split(spans: Vec<Span>) -> Vec<Vec<Span>> {
    if spans.iter().map(|s| s.text.len()).sum::<usize>() <= TEXT_CHARS {
        return vec![spans];
    }
    let (mut out, mut cur, mut n) = (vec![], vec![], 0);
    for s in spans {
        let mut part = String::new();
        for c in s.text.chars() {
            n += 1;
            if n > TEXT_CHARS && c.is_whitespace() || n > 2 * TEXT_CHARS {
                if !c.is_whitespace() {
                    part.push(c);
                }
                cur.push(Span { text: std::mem::take(&mut part), ..s.clone() });
                out.push(std::mem::take(&mut cur));
                n = 0;
            } else {
                part.push(c);
            }
        }
        if !part.is_empty() {
            cur.push(Span { text: part, ..s });
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Classe de cada caractere de um trecho de código.
fn classes(l: &'static lang::Lang, text: &str) -> Vec<Class> {
    let Some(mut h) = Highlighter::new(l) else { return vec![] };
    let r = Rope::from_str(text);
    h.sync(&r, 1);
    h.run(0, std::time::Duration::from_secs(5));
    let mut v = Vec::with_capacity(r.len_chars());
    for i in 0..r.len_lines() {
        v.extend(crate::view::row_classes(&h, &r, r.line_to_char(i)..r.line_to_char(i + 1)));
    }
    v
}

fn runs(c: &[Class]) -> Vec<(usize, Class)> {
    let mut v: Vec<(usize, Class)> = vec![];
    for c in c {
        match v.last_mut() {
            Some(l) if l.1 == *c => l.0 += 1,
            _ => v.push((1, *c)),
        }
    }
    v
}

pub fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES | Options::ENABLE_GFM | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

pub fn parse(text: &str) -> Page {
    let o = options();
    let mut b = Build { lines: lines_of(text), ..Default::default() };
    let mut code: Option<(String, String, bool)> = None;
    let mut meta = false;
    let mut block: Option<String> = None;
    let mut table: Option<(Vec<Side>, Vec<(usize, Vec<Vec<Span>>)>, f32)> = None;
    for (e, r) in Parser::new_ext(text, o).into_offset_iter() {
        match e {
            Event::Start(t) => match t {
                Tag::Paragraph => {
                    b.flush();
                    b.at(r.start);
                    b.loose = b.marker.is_some() || b.loose && !b.lists.is_empty();
                }
                Tag::Heading { level, .. } => {
                    b.flush();
                    b.at(r.start);
                    b.level = level as u8;
                }
                Tag::BlockQuote(k) => {
                    b.flush();
                    b.at(r.start);
                    let k = match k {
                        None => Quote::Plain,
                        Some(BlockQuoteKind::Note) => Quote::Note,
                        Some(BlockQuoteKind::Tip) => Quote::Tip,
                        Some(BlockQuoteKind::Important) => Quote::Important,
                        Some(BlockQuoteKind::Warning) => Quote::Warning,
                        Some(BlockQuoteKind::Caution) => Quote::Caution,
                    };
                    b.quotes += 1;
                    b.pads.push(Pad::Quote(b.quotes, k));
                    let title = match k {
                        Quote::Plain => continue,
                        Quote::Note => (icons::INFO, "Nota"),
                        Quote::Tip => (icons::SPARKLE, "Dica"),
                        Quote::Important => (icons::WARNING_CIRCLE, "Importante"),
                        Quote::Warning => (icons::WARNING, "Atenção"),
                        Quote::Caution => (icons::X_CIRCLE, "Cuidado"),
                    };
                    b.push(&format!("{}\u{a0} {}", title.0, title.1), Style { bold: true, accent: Some(k), ..Default::default() }, None);
                    b.flush();
                }
                Tag::CodeBlock(k) => {
                    b.flush();
                    b.at(r.start);
                    let (name, fenced) = match k {
                        CodeBlockKind::Fenced(s) => (s.split([' ', ',', '{', '\t']).next().unwrap_or("").to_string(), true),
                        CodeBlockKind::Indented => (String::new(), false),
                    };
                    code = Some((String::new(), name, fenced));
                }
                Tag::MetadataBlock(_) => {
                    b.flush();
                    b.at(r.start);
                    meta = true;
                    code = Some((String::new(), "yaml".into(), true));
                }
                Tag::HtmlBlock => {
                    b.flush();
                    b.at(r.start);
                    block = Some(String::new());
                }
                Tag::List(n) => {
                    b.flush();
                    if b.lists.is_empty() {
                        (b.loose, b.fresh) = (false, true);
                    }
                    b.lists.push(n);
                }
                Tag::Item => {
                    b.flush();
                    b.at(r.start);
                    let depth = b.lists.iter().filter(|l| l.is_none()).count().saturating_sub(1) as u8;
                    b.marker = Some(match b.lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            Marker::Number(format!("{}.", *n - 1))
                        }
                        _ => Marker::Bullet(depth),
                    });
                    b.pads.push(Pad::Item);
                }
                Tag::FootnoteDefinition(n) => {
                    b.flush();
                    b.at(r.start);
                    let i = note(&mut b.notes, &n);
                    b.ids.push(format!("nota-{i}"));
                    b.marker = Some(Marker::Number(format!("{i}.")));
                    b.pads.push(Pad::Item);
                }
                Tag::Table(a) => {
                    b.flush();
                    b.at(r.start);
                    let gap = b.gap();
                    table = Some((a.iter().map(|a| match a { Alignment::Center => Side::Center, Alignment::Right => Side::Right, _ => Side::Left }).collect(), vec![], gap));
                }
                Tag::TableHead | Tag::TableRow => {
                    b.at(r.start);
                    if let Some(t) = &mut table {
                        t.1.push((b.line, vec![]));
                    }
                }
                Tag::TableCell => {
                    b.spans.clear();
                    b.cell = true;
                }
                Tag::Emphasis => b.st.italic += 1,
                Tag::Strong => b.st.bold += 1,
                Tag::Strikethrough => b.st.strike += 1,
                Tag::Link { dest_url, link_type, .. } => {
                    let mail = matches!(link_type, pulldown_cmark::LinkType::Email);
                    b.links.push(Some(if mail { format!("mailto:{dest_url}").into() } else { Arc::from(&*dest_url) }));
                }
                Tag::Image { dest_url, .. } => {
                    // imagem dentro do texto alternativo de outra: vale a de fora
                    b.image.get_or_insert((dest_url.to_string(), String::new()));
                }
                _ => {}
            },
            Event::End(t) => match t {
                TagEnd::Paragraph | TagEnd::Heading(_) => {
                    b.flush();
                    b.level = 0;
                    b.html = Html::default();
                }
                TagEnd::BlockQuote(_) => {
                    b.flush();
                    b.pads.pop();
                }
                TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                    if let Some((t, name, fenced)) = code.take() {
                        b.code(&t.replace("\r\n", "\n"), &name, fenced);
                    }
                    meta = false;
                }
                TagEnd::HtmlBlock => {
                    if let Some(s) = block.take() {
                        b.html(&s, true);
                        b.flush();
                    }
                }
                TagEnd::Item | TagEnd::FootnoteDefinition => {
                    b.flush();
                    if b.marker.is_some() {
                        // item vazio ainda mostra o marcador
                        let gap = b.gap();
                        b.leaf(Body::Text { level: 0, spans: vec![] }, gap);
                    }
                    b.html = Html::default();
                    // sobras de <li> sem fechar também saem aqui
                    b.pads.pop();
                }
                TagEnd::List(_) => {
                    b.flush();
                    b.lists.pop();
                }
                TagEnd::TableCell => {
                    let c = b.take();
                    b.cell = false;
                    b.html = Html::default();
                    if let Some(r) = table.as_mut().and_then(|t| t.1.last_mut()) {
                        r.1.push(c);
                    }
                }
                TagEnd::Table => {
                    if let Some((sides, rows, gap)) = table.take() {
                        b.table(sides, rows, gap);
                    }
                }
                TagEnd::Emphasis => b.st.italic = b.st.italic.saturating_sub(1),
                TagEnd::Strong => b.st.bold = b.st.bold.saturating_sub(1),
                TagEnd::Strikethrough => b.st.strike = b.st.strike.saturating_sub(1),
                TagEnd::Link => {
                    b.links.pop();
                }
                TagEnd::Image => {
                    if let Some((src, alt)) = b.image.take() {
                        b.picture(&src, &alt);
                    }
                }
                _ => {}
            },
            Event::Text(t) => match &mut code {
                Some(c) => c.0.push_str(&t),
                None => b.text(&t),
            },
            Event::Code(t) => {
                if b.image.is_some() {
                    b.text(&t);
                } else {
                    b.push(&t, Style { code: true, ..b.style() }, b.link());
                }
            }
            Event::SoftBreak => b.text(" "),
            Event::HardBreak => b.text("\n"),
            Event::Rule => {
                b.flush();
                b.at(r.start);
                b.leaf(Body::Rule, 1.0);
            }
            Event::TaskListMarker(on) => {
                // o `[ ]` começa no colchete
                let at = r.start + text[r.clone()].find('[').unwrap_or(0);
                b.marker = Some(Marker::Task(on, at));
            }
            Event::Html(s) => match &mut block {
                Some(b) => b.push_str(&s),
                None => b.html(&s, true),
            },
            Event::InlineHtml(s) => b.html(&s, false),
            Event::FootnoteReference(n) => {
                let i = note(&mut b.notes, &n);
                b.push(&format!("[{i}]"), Style { small: true, ..b.style() }, Some(format!("#nota-{i}").into()));
            }
            Event::InlineMath(t) | Event::DisplayMath(t) => b.push(&t, Style { code: true, ..Default::default() }, None),
        }
    }
    let _ = meta;
    b.flush();
    let mut p = b.page;
    p.words = b.plain.split_whitespace().filter(|w| w.contains(char::is_alphanumeric)).count();
    p.plain = Rope::from_str(&b.plain);
    p
}

fn note(v: &mut Vec<String>, n: &str) -> usize {
    v.iter().position(|x| x == n).unwrap_or_else(|| {
        v.push(n.into());
        v.len() - 1
    }) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(s: &str) -> String {
        clean(&parse(s).plain.to_string())
    }
    fn links(s: &str) -> Vec<(String, String)> {
        parse(s).leaves.iter().flat_map(|l| l.parts().concat()).filter_map(|s| Some((s.text.clone(), s.link?.to_string()))).collect()
    }

    #[test]
    fn blocks_and_lines() {
        let p = parse("# Um\r\n\r\ntexto *a* **b**\r\nsegue\r\n\r\n- x\r\n- y\r\n  - z\r\n\r\n```rust\r\nfn f() {}\r\nlet a;\r\n```\r\n");
        let v: Vec<_> = p.leaves.iter().map(|l| (l.line, l.pads.len(), l.marker.clone())).collect();
        assert_eq!(v, [(0, 0, None), (2, 0, None), (5, 1, Some(Marker::Bullet(0))), (6, 1, Some(Marker::Bullet(0))), (7, 2, Some(Marker::Bullet(1))), (9, 0, None)]);
        assert_eq!(p.plain.to_string(), "Um\n\ntexto a b segue\n\nx\ny\nz\n\nfn f() {}\nlet a;");
        assert!(matches!(&p.leaves[5].body, Body::Code { classes, .. } if classes[0] == (2, Class::Keyword)));
        assert_eq!(p.heads, [Head { level: 1, text: "Um".into(), leaf: 0 }]);
        // cada folha conhece o próprio trecho
        for l in &p.leaves {
            if let Body::Text { spans, .. } = &l.body {
                assert_eq!(p.plain.slice(l.plain.clone()).to_string(), text_of(spans));
            }
        }
    }

    #[test]
    fn tasks_point_to_the_file() {
        let s = "ação\n\n- [ ] um\n- [x] dois\n\n1. [X] três\n";
        let v: Vec<_> = parse(s).leaves.iter().filter_map(|l| if let Some(Marker::Task(on, at)) = l.marker { Some((on, s[at..at + 3].to_string())) } else { None }).collect();
        assert_eq!(v, [(false, "[ ]".into()), (true, "[x]".into()), (true, "[X]".into())]);
    }

    #[test]
    fn anchors_like_github() {
        let p = parse("# Olá, Mundo!\n## Seção `x_y` 2\n## Olá Mundo\n<a name=\"aqui\"></a>\ntexto\n");
        let mut a: Vec<_> = p.anchors.iter().map(|(k, v)| (*v, k.as_str())).collect();
        a.sort();
        assert_eq!(a, [(0, "olá-mundo"), (1, "seção-x_y-2"), (2, "olá-mundo-1"), (3, "aqui")]);
    }

    #[test]
    fn loose_addresses() {
        let l = |s| links(s).into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(l("veja https://a.com/x_(y), e (http://b.com/z). www.c.org!"), ["https://a.com/x_(y)", "http://b.com/z", "https://www.c.org"]);
        assert_eq!(l("`https://a.com` https:// xhttp://b.com www."), Vec::<String>::new());
        assert_eq!(l("www.a//ção"), ["https://www.a//ção"]);
        assert_eq!(l("[a](b.md) <https://c.com> <x@y.com>"), ["b.md", "https://c.com", "mailto:x@y.com"]);
        assert_eq!(l("https://a.com/ação-é_b_c\nhttps://d.com"), ["https://a.com/ação-é_b_c", "https://d.com"]);
    }

    #[test]
    fn html_inside() {
        assert_eq!(plain("<div align=center>\n  <b>a</b> &amp; b<br>c\n</div>\n\n<!-- nada -->\n\nx<sub>2</sub> <kbd>E</kbd>"), "a & b\nc\n\nx2 E");
        assert_eq!(plain("<script>alert('<b>')</script>\n\nfim"), "fim");
        assert_eq!(plain("a < b e c > d"), "a < b e c > d");
        let p = parse("<p><img src=\"a b.png\" alt='Foto'></p>\n\n<img src=https://x.com/y.svg>");
        assert!(matches!(&p.leaves[0].body, Body::Image { src, alt, .. } if src == "a b.png" && alt == "Foto"));
        assert_eq!(links("<img src=https://x.com/y.svg>")[0].1, "https://x.com/y.svg");
        assert_eq!(links("<a href=\"z.md\">zê</a> fora"), [("zê".to_string(), "z.md".to_string())]);
        // marca sem fechar não contamina o resto
        assert!(!parse("a <b>b\n\nc").leaves[1].parts()[0][0].style.bold);
    }

    #[test]
    fn tables_quotes_notes() {
        let p = parse("| a | b |\n|--:|:-:|\n| 1 | **2** x |\n| 3 |\n\n> [!NOTE]\n> oi\n> > fundo\n\nt[^z]\n\n[^z]: nota\n");
        assert_eq!(clean(&p.plain.to_string()), "a\tb\n1\t2 x\n3\t\n\n\u{a0} Nota\noi\n\nfundo\n\nt[1]\n\nnota".replace("Nota\noi", "Nota\n\noi"));
        assert!(matches!(&p.leaves[0].body, Body::Row { table, head: true, .. } if table.sides == [Side::Right, Side::Center]));
        let q: Vec<_> = p.leaves.iter().map(|l| l.pads.len()).collect();
        assert_eq!(q, [0, 0, 0, 1, 1, 2, 0, 1]);
        assert_eq!(p.leaves[3].pads[0], p.leaves[5].pads[0], "a mesma citação");
        assert!(p.anchors.contains_key("nota-1"));
    }

    #[test]
    fn long_things_are_cut() {
        let code = format!("```\n{}```\n", "linha\n".repeat(500));
        let p = parse(&code);
        assert_eq!(p.leaves.len(), 500usize.div_ceil(CODE_LINES));
        assert_eq!((p.leaves[1].line, p.leaves[2].line), (1 + CODE_LINES, 1 + 2 * CODE_LINES));
        let text = "palavra ação ".repeat(4000);
        let p = parse(&text);
        assert!(p.leaves.len() > 5 && p.leaves.iter().all(|l| l.plain.len() <= TEXT_CHARS + 20));
        assert_eq!(p.plain.to_string().split_whitespace().count(), 8000);
        assert_eq!(p.words, 8000);
    }

    /// Montagens ao acaso: nada quebra e as posições sempre fecham.
    #[test]
    fn random_documents() {
        let bits = ["# ", "- ", "1. ", "> ", "```\n", "~~~rs\n", "|a|b|\n|-|-|\n|", "| ", "\n", "\n\n", "\r\n", "\r", "  ", "    ", "\t", "*", "**", "_", "~~", "`", "[x](", "](", ")", "![", "[ ] ", "[x] ", "[^1]", "[^1]: ", "<b>", "</b>", "<li>", "</li>", "<h2>", "</h2>", "<td>", "<p", ">", "<!--", "-->", "<img src=a.png>", "&amp;", "&#x41;", "&", "https://é.com/(", "www.", "---\n", "> [!TIP]\n", "ação", "漢字", "👩‍👩‍👧", "\u{0}", "$x$", "\\", "<a href='", "<script>", "texto "];
        let mut x = 88172645463325252u64;
        let mut next = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for _ in 0..4000 {
            let s: String = (0..next(60)).map(|_| bits[next(bits.len())]).collect();
            let p = parse(&s);
            let n = Rope::from_str(&s).len_lines();
            let mut end = 0;
            for l in &p.leaves {
                assert!(l.plain.start >= end && l.plain.end <= p.plain.len_chars() && l.line < n, "{s:?}");
                end = l.plain.end;
                let t: String = l.parts().iter().map(|c| text_of(c)).collect::<Vec<_>>().join("\t");
                if !matches!(l.body, Body::Code { .. }) {
                    assert_eq!(p.plain.slice(l.plain.clone()).to_string(), t, "{s:?}");
                }
                if let Some(Marker::Task(_, at)) = l.marker {
                    assert_eq!(s.as_bytes()[at], b'[', "{s:?}");
                }
            }
            assert!(p.heads.iter().all(|h| h.leaf < p.leaves.len()), "{s:?}");
            assert!(p.anchors.values().all(|h| *h < p.leaves.len()), "{s:?}");
        }
    }

    /// Conferência com outro leitor: despeja o texto de cada arquivo da lista.
    #[test]
    #[ignore]
    fn corpus() {
        let list = std::fs::read_to_string(std::env::var("FITXT_LISTA").unwrap()).unwrap();
        for f in list.lines() {
            if let Ok(s) = std::fs::read_to_string(f) {
                let t = clean(&parse(&s).plain.to_string());
                std::fs::write(format!("{}/{}.txt", std::env::var("FITXT_SAIDA").unwrap(), f.replace('/', "_")), t).unwrap();
            }
        }
    }
}
