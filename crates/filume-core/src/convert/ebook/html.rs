//! HTML dos livros: leitura tolerante (EPUB, MOBI, páginas soltas) e
//! saneamento para um modelo de blocos com só o que um livro precisa.
//!
//! Scripts, formulários, objetos, áudio/vídeo e endereços que não sejam
//! http(s)/mailto nunca passam. Imagens só entram se vierem de dentro do
//! próprio livro (quem decide é o `Res` de cada leitor).

use std::collections::HashMap;

use super::super::doc::unescape_html;

// ------------------------------------------------------------------ árvore bruta

#[derive(Debug, Default)]
pub struct El {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Node>,
}

#[derive(Debug)]
pub enum Node {
    El(El),
    Text(String),
}

impl El {
    pub fn attr(&self, n: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str())
    }
    /// Nome sem prefixo de espaço de nomes (`dc:title` → `title`).
    pub fn local(&self) -> &str {
        local(&self.name)
    }
    /// Texto de tudo que está dentro.
    pub fn text(&self) -> String {
        let mut s = String::new();
        fn go(e: &El, s: &mut String) {
            for k in &e.kids {
                match k {
                    Node::Text(t) => s.push_str(t),
                    Node::El(c) => go(c, s),
                }
            }
        }
        go(self, &mut s);
        s
    }
    /// Filhos que são elementos.
    pub fn children(&self) -> impl Iterator<Item = &El> {
        self.kids.iter().filter_map(|k| if let Node::El(e) = k { Some(e) } else { None })
    }
    /// Primeiro descendente com esse nome local (busca em profundidade).
    pub fn find(&self, name: &str) -> Option<&El> {
        for c in self.children() {
            if c.local() == name {
                return Some(c);
            }
            if let Some(f) = c.find(name) {
                return Some(f);
            }
        }
        None
    }
    /// Todos os descendentes com esse nome local, em ordem.
    pub fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a El>) {
        for c in self.children() {
            if c.local() == name {
                out.push(c);
            }
            c.find_all(name, out);
        }
    }
}

pub fn local(n: &str) -> &str {
    n.rsplit(':').next().unwrap_or(n)
}

/// Página lida: a árvore, as folhas de estilo e o título.
pub struct Page {
    pub root: El,
    /// Conteúdo dos `<style>`.
    pub css: Vec<String>,
    /// `href` dos `<link rel="stylesheet">`.
    pub sheets: Vec<String>,
    pub title: String,
    /// Desenhos SVG embutidos no texto que não puderam ser levados.
    pub svg_dropped: usize,
    pub truncated: bool,
}

const MAX_NODES: usize = 3_000_000;
const MAX_DEPTH: usize = 256;

fn is_void(n: &str) -> bool {
    matches!(
        n,
        "br" | "hr" | "img" | "meta" | "link" | "input" | "col" | "area" | "base" | "wbr" | "source" | "embed" | "param" | "track" | "keygen" | "image" | "mbp:pagebreak" | "basefont" | "frame"
    )
}

fn closes_p(n: &str) -> bool {
    matches!(
        n,
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "dl" | "table" | "blockquote" | "pre" | "hr" | "section" | "article" | "header" | "footer" | "aside" | "nav" | "figure" | "address" | "center" | "form" | "li" | "dt" | "dd" | "main" | "figcaption" | "mbp:pagebreak"
    )
}

fn find_ci(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let last = hay.len() - needle.len();
    let mut i = from;
    while i <= last {
        if hay[i].eq_ignore_ascii_case(&needle[0]) && hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Lê `<nome atributos...>` a partir de `from` (que aponta para `<`).
/// Devolve nome (minúsculo), atributos, se fecha sozinho e onde termina.
fn parse_tag(src: &str, from: usize) -> Option<(String, Vec<(String, String)>, bool, usize)> {
    let b = src.as_bytes();
    let mut j = from + 1;
    let start = j;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b':' | b'-' | b'_')) {
        j += 1;
    }
    if j == start || !b[start].is_ascii_alphabetic() {
        return None;
    }
    let name = src[start..j].to_ascii_lowercase();
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut selfc = false;
    loop {
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= b.len() {
            return Some((name, attrs, selfc, b.len()));
        }
        match b[j] {
            b'>' => return Some((name, attrs, selfc, j + 1)),
            b'/' => {
                selfc = true;
                j += 1;
                continue;
            }
            _ => {}
        }
        selfc = false;
        let ns = j;
        while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'=' | b'>' | b'/') {
            j += 1;
        }
        if j == ns {
            j += 1; // caractere estranho: pula
            continue;
        }
        let an = src[ns..j].to_ascii_lowercase();
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut val = String::new();
        if j < b.len() && b[j] == b'=' {
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                let q = b[j];
                let vs = j + 1;
                let ve = b[vs..].iter().position(|&c| c == q).map(|k| vs + k);
                match ve {
                    Some(ve) => {
                        val = unescape_html(&src[vs..ve]);
                        j = ve + 1;
                    }
                    None => {
                        let ve = b[vs..].iter().position(|&c| c == b'>').map(|k| vs + k).unwrap_or(b.len());
                        val = unescape_html(&src[vs..ve]);
                        j = ve;
                    }
                }
            } else {
                let vs = j;
                while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                    j += 1;
                }
                val = unescape_html(&src[vs..j]);
            }
        }
        if attrs.len() < 64 && !attrs.iter().any(|(k, _)| *k == an) {
            attrs.push((an, val));
        }
    }
}

struct Tree {
    stack: Vec<El>,
    nodes: usize,
}

impl Tree {
    fn top(&mut self) -> &mut El {
        self.stack.last_mut().unwrap()
    }
    fn text(&mut self, t: String) {
        if t.is_empty() {
            return;
        }
        self.nodes += 1;
        let top = self.top();
        if let Some(Node::Text(prev)) = top.kids.last_mut() {
            prev.push_str(&t);
        } else {
            top.kids.push(Node::Text(t));
        }
    }
    fn pop(&mut self) {
        if self.stack.len() > 1 {
            let e = self.stack.pop().unwrap();
            self.top().kids.push(Node::El(e));
        }
    }
    /// Fecha até (e inclusive) o elemento `name`, se estiver aberto antes de um dos `stop`.
    fn close_open(&mut self, name: &str, stop: &[&str]) {
        for k in (1..self.stack.len()).rev() {
            let n = self.stack[k].name.as_str();
            if n == name {
                while self.stack.len() > k {
                    self.pop();
                }
                return;
            }
            if stop.contains(&n) {
                return;
            }
        }
    }
    fn open(&mut self, name: String, attrs: Vec<(String, String)>, selfc: bool) {
        self.nodes += 1;
        if closes_p(&name) && self.top().name == "p" {
            self.pop();
        }
        match name.as_str() {
            "li" => self.close_open("li", &["ul", "ol", "menu", "dir", "table"]),
            "dt" | "dd" => {
                self.close_open("dt", &["dl", "table"]);
                self.close_open("dd", &["dl", "table"]);
            }
            "tr" => self.close_open("tr", &["table"]),
            "td" | "th" => {
                self.close_open("td", &["tr", "table"]);
                self.close_open("th", &["tr", "table"]);
            }
            "thead" | "tbody" | "tfoot" => {
                for t in ["thead", "tbody", "tfoot"] {
                    self.close_open(t, &["table"]);
                }
            }
            _ => {}
        }
        let el = El { name, attrs, kids: Vec::new() };
        if selfc || is_void(&el.name) {
            self.top().kids.push(Node::El(el));
        } else if self.stack.len() >= MAX_DEPTH {
            // profundo demais: o conteúdo fica no pai
        } else {
            self.stack.push(el);
        }
    }
    fn close(&mut self, name: &str) {
        if name == "br" {
            self.top().kids.push(Node::El(El { name: "br".into(), ..Default::default() }));
            return;
        }
        if let Some(k) = (1..self.stack.len()).rev().find(|&k| self.stack[k].name == name) {
            while self.stack.len() > k {
                self.pop();
            }
        }
    }
}

/// Lê HTML ou XHTML (também serve para os XML do EPUB: OPF, NCX...).
pub fn parse(src: &str) -> Page {
    let mut t = Tree { stack: vec![El { name: "#root".into(), ..Default::default() }], nodes: 0 };
    let mut page = Page { root: El::default(), css: Vec::new(), sheets: Vec::new(), title: String::new(), svg_dropped: 0, truncated: false };
    let b = src.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if t.nodes > MAX_NODES {
            page.truncated = true;
            break;
        }
        if b[i] != b'<' {
            let j = src[i..].find('<').map(|j| i + j).unwrap_or(b.len());
            t.text(unescape_html(&src[i..j]));
            i = j;
            continue;
        }
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            i = rest.find("-->").map(|j| i + j + 3).unwrap_or(b.len());
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let j = rest.find("]]>").map(|j| i + j).unwrap_or(b.len());
            t.text(src[i + 9..j.max(i + 9)].to_string());
            i = (j + 3).min(b.len());
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            i = rest.find('>').map(|j| i + j + 1).unwrap_or(b.len());
            continue;
        }
        if rest.starts_with("</") {
            let ns = i + 2;
            let mut j = ns;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b':' | b'-' | b'_')) {
                j += 1;
            }
            let name = src[ns..j].to_ascii_lowercase();
            i = src[j..].find('>').map(|k| j + k + 1).unwrap_or(b.len());
            if !name.is_empty() {
                t.close(&name);
            }
            continue;
        }
        let Some((name, attrs, selfc, end)) = parse_tag(src, i) else {
            t.text("<".into());
            i += 1;
            continue;
        };
        i = end;
        let raw = matches!(name.as_str(), "script" | "style" | "title" | "textarea" | "xmp" | "noscript" | "iframe" | "noembed" | "noframes" | "template" | "object" | "math" | "svg" | "audio" | "video" | "select");
        if raw && !selfc {
            let close = format!("</{name}");
            let k = find_ci(b, i, close.as_bytes()).unwrap_or(b.len());
            let inner = &src[i..k];
            i = src[k..].find('>').map(|j| k + j + 1).unwrap_or(b.len());
            match name.as_str() {
                "style" => page.css.push(inner.to_string()),
                "title" => {
                    if page.title.is_empty() {
                        page.title = unescape_html(inner).split_whitespace().collect::<Vec<_>>().join(" ");
                    }
                }
                "svg" => {
                    // capa em SVG (<svg><image xlink:href="capa.jpg"/></svg>): vira <img>
                    let mut found = false;
                    let ib = inner.as_bytes();
                    let mut p = 0;
                    while let Some(q) = find_ci(ib, p, b"<image") {
                        if let Some((_, a, _, e)) = parse_tag(inner, q) {
                            let href = a.iter().find(|(k, _)| k == "xlink:href" || k == "href").map(|(_, v)| v.clone());
                            if let Some(h) = href {
                                t.open("img".into(), vec![("src".into(), h)], true);
                                found = true;
                            }
                            p = e;
                        } else {
                            p = q + 1;
                        }
                    }
                    if !found {
                        page.svg_dropped += 1;
                    }
                }
                "math" => {
                    // fórmula: fica o texto dela
                    let p = parse(inner);
                    let txt = p.root.text();
                    t.text(txt.split_whitespace().collect::<Vec<_>>().join(" "));
                }
                _ => {}
            }
            continue;
        }
        if name == "link" {
            let rel = attrs.iter().find(|(k, _)| k == "rel").map(|(_, v)| v.to_ascii_lowercase()).unwrap_or_default();
            if rel.contains("stylesheet") {
                if let Some((_, h)) = attrs.iter().find(|(k, _)| k == "href") {
                    page.sheets.push(h.clone());
                }
            }
        }
        t.open(name, attrs, selfc);
    }
    while t.stack.len() > 1 {
        t.pop();
    }
    page.root = t.stack.pop().unwrap();
    page
}

// ------------------------------------------------------------------ CSS (o essencial)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Auto,
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Css {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub align: Option<Align>,
    /// Tamanho da letra relativo ao do pai.
    pub size: Option<f32>,
    pub indent: Option<f32>,
    pub margin: Option<f32>,
    pub brk: Option<bool>,
    pub hidden: Option<bool>,
    pub vpos: Option<i8>,
    pub mono: Option<bool>,
}

impl Css {
    fn merge(&mut self, o: &Css) {
        macro_rules! m {
            ($($f:ident),*) => { $( if o.$f.is_some() { self.$f = o.$f; } )* };
        }
        m!(bold, italic, underline, strike, align, size, indent, margin, brk, hidden, vpos, mono);
    }
}

fn num_prefix(v: &str) -> Option<(f32, &str)> {
    let v = v.trim();
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+')).unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    n.is_finite().then_some((n, v[end..].trim()))
}

/// Medida horizontal em "em".
fn len_em(v: &str) -> Option<f32> {
    let (n, unit) = num_prefix(v)?;
    let r = match unit {
        "em" | "rem" => n,
        "px" => n / 16.0,
        "pt" => n / 12.0,
        "ex" => n / 2.0,
        "" if n == 0.0 => 0.0,
        "in" => n * 6.0,
        "cm" => n * 2.36,
        "mm" => n * 0.236,
        _ => return None,
    };
    Some(r.clamp(-10.0, 20.0))
}

fn font_size(v: &str) -> Option<f32> {
    let k = match v {
        "xx-small" => 0.6,
        "x-small" => 0.75,
        "small" => 0.89,
        "medium" => 1.0,
        "large" => 1.2,
        "x-large" => 1.5,
        "xx-large" => 2.0,
        "smaller" => 0.83,
        "larger" => 1.2,
        _ => {
            let (n, unit) = num_prefix(v)?;
            match unit {
                "em" | "rem" => n,
                "%" => n / 100.0,
                "px" => n / 16.0,
                "pt" => n / 12.0,
                _ => return None,
            }
        }
    };
    (k > 0.0).then_some(k.clamp(0.3, 5.0))
}

fn decl(css: &mut Css, prop: &str, v: &str) {
    let v = v.trim().trim_end_matches("!important").trim().to_ascii_lowercase();
    match prop {
        "font-weight" => {
            css.bold = match v.as_str() {
                "bold" | "bolder" => Some(true),
                "normal" | "lighter" => Some(false),
                n => n.parse::<u32>().ok().map(|n| n >= 600),
            }
        }
        "font-style" => css.italic = Some(v.starts_with("italic") || v.starts_with("oblique")),
        "font" => {
            if v.contains("bold") {
                css.bold = Some(true);
            }
            if v.contains("italic") || v.contains("oblique") {
                css.italic = Some(true);
            }
        }
        "text-decoration" | "text-decoration-line" => {
            if v.contains("none") {
                css.underline = Some(false);
                css.strike = Some(false);
            }
            if v.contains("underline") {
                css.underline = Some(true);
            }
            if v.contains("line-through") {
                css.strike = Some(true);
            }
        }
        "text-align" => {
            css.align = match v.as_str() {
                "left" | "start" => Some(Align::Left),
                "center" | "-webkit-center" => Some(Align::Center),
                "right" | "end" => Some(Align::Right),
                "justify" => Some(Align::Justify),
                _ => None,
            }
        }
        "font-size" => css.size = font_size(&v),
        "text-indent" => css.indent = len_em(&v),
        "margin-left" => css.margin = len_em(&v),
        "margin" => {
            let p: Vec<&str> = v.split_whitespace().collect();
            let left = match p.len() {
                1 => p[0],
                2 | 3 => p[1],
                4 => p[3],
                _ => return,
            };
            css.margin = len_em(left);
        }
        "page-break-before" | "break-before" => css.brk = Some(matches!(v.as_str(), "always" | "page" | "left" | "right" | "recto" | "verso")),
        "display" => {
            if v == "none" {
                css.hidden = Some(true)
            }
        }
        "vertical-align" => {
            css.vpos = match v.as_str() {
                "super" => Some(1),
                "sub" => Some(-1),
                "baseline" => Some(0),
                _ => css.vpos,
            }
        }
        "font-family" => css.mono = Some(v.contains("monospace") || v.contains("courier") || v.contains("consolas") || v.contains("mono")),
        _ => {}
    }
}

/// Estilo em linha (`style="..."`).
pub fn inline_css(s: &str) -> Css {
    let mut c = Css::default();
    for d in s.split(';') {
        if let Some((p, v)) = d.split_once(':') {
            decl(&mut c, p.trim().to_ascii_lowercase().as_str(), v);
        }
    }
    c
}

/// Folha de estilos com seletores simples (`p`, `.classe`, `p.classe`).
#[derive(Default)]
pub struct Sheet {
    /// (marca, classes, estilo), na ordem da folha.
    rules: Vec<(Option<String>, Vec<String>, Css)>,
}

impl Sheet {
    pub fn add(&mut self, text: &str) {
        if self.rules.len() > 20_000 {
            return;
        }
        // tira comentários
        let mut s = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(i) = rest.find("/*") {
            s.push_str(&rest[..i]);
            rest = rest[i + 2..].find("*/").map(|j| &rest[i + 2 + j + 2..]).unwrap_or("");
        }
        s.push_str(rest);
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let Some(open) = s[i..].find('{').map(|j| i + j) else { break };
            let sel = s[i..open].trim();
            // fim do bloco (com chaves internas, p.ex. @media)
            let mut depth = 0;
            let mut close = b.len();
            for (k, &c) in b.iter().enumerate().skip(open) {
                if c == b'{' {
                    depth += 1;
                } else if c == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        close = k;
                        break;
                    }
                }
            }
            let body = &s[open + 1..close.min(b.len())];
            i = close + 1;
            let sel = sel.rsplit(';').next().unwrap_or(sel).trim(); // sobra de @import/@charset
            if sel.starts_with('@') {
                continue;
            }
            let css = inline_css(body);
            if css == Css::default() {
                continue;
            }
            for one in sel.split(',') {
                if let Some((tag, classes)) = simple_selector(one.trim()) {
                    self.rules.push((tag, classes, css));
                }
            }
        }
    }

    fn for_el(&self, tag: &str, classes: &[&str]) -> Css {
        let mut c = Css::default();
        // marca sozinha primeiro, depois as com classe (mais específicas)
        for pass in 0..2 {
            for (t, cl, css) in &self.rules {
                if (pass == 0) != cl.is_empty() {
                    continue;
                }
                if t.as_deref().is_some_and(|t| t != tag) {
                    continue;
                }
                if cl.iter().all(|x| classes.contains(&x.as_str())) {
                    c.merge(css);
                }
            }
        }
        c
    }
}

fn simple_selector(s: &str) -> Option<(Option<String>, Vec<String>)> {
    if s.is_empty() || s.contains(|c: char| c.is_whitespace() || matches!(c, '>' | '+' | '~' | ':' | '[' | '#' | '*')) {
        return None;
    }
    let mut parts = s.split('.');
    let tag = parts.next().unwrap_or("");
    let classes: Vec<String> = parts.map(String::from).collect();
    if classes.iter().any(|c| c.is_empty()) {
        return None;
    }
    let tag = (!tag.is_empty()).then(|| tag.to_ascii_lowercase());
    if tag.is_none() && classes.is_empty() {
        return None;
    }
    Some((tag, classes))
}

// ------------------------------------------------------------------ modelo saneado

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    /// 1 = sobrescrito, -1 = subscrito.
    pub vpos: i8,
    /// Degraus de tamanho em relação ao bloco (-2 a 3).
    pub size: i8,
    /// `#id` interno ou endereço http(s)/mailto.
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inl {
    Text(String, Style),
    Img { img: usize, alt: String, style: Style },
    Br,
    Anchor(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BAttr {
    pub id: Option<String>,
    pub align: Align,
    pub indent: Option<f32>,
    pub margin: Option<f32>,
    pub size: i8,
    pub brk: bool,
}

impl BAttr {
    pub fn is_plain(&self) -> bool {
        *self == BAttr::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PKind {
    P,
    H(u8),
    Pre,
    Caption,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Para { kind: PKind, at: BAttr, inl: Vec<Inl> },
    List { ordered: bool, start: u32, at: BAttr, items: Vec<Vec<Block>> },
    Quote { at: BAttr, blocks: Vec<Block> },
    Div { at: BAttr, blocks: Vec<Block> },
    Table { at: BAttr, rows: Vec<Vec<Cell>> },
    Rule,
    /// Quebra de página / fim de capítulo.
    Break,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub header: bool,
    pub colspan: u32,
    pub rowspan: u32,
    pub at: BAttr,
    pub blocks: Vec<Block>,
}

/// Quem resolve links, imagens e âncoras (cada leitor tem o seu).
pub trait Res {
    /// Link bruto → `#idglobal` ou endereço externo seguro; `None` tira o link.
    fn link(&mut self, href: &str) -> Option<String>;
    /// Imagem → índice no livro.
    fn img(&mut self, src: &str) -> Option<usize>;
    /// Âncora bruta → id global (único no livro).
    fn id(&mut self, raw: &str) -> String;
}

/// Contagem do que ficou de fora.
#[derive(Default, Debug)]
pub struct Dropped {
    pub media: usize,
    pub images: usize,
    pub forms: usize,
    pub svg: usize,
}

#[derive(Clone)]
struct St {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    vpos: i8,
    size: f32,
    link: Option<String>,
    align: Align,
    pre: bool,
}

impl Default for St {
    fn default() -> Self {
        St { bold: false, italic: false, underline: false, strike: false, code: false, vpos: 0, size: 1.0, link: None, align: Align::Auto, pre: false }
    }
}

fn size_step(f: f32) -> i8 {
    if f >= 1.7 {
        3
    } else if f >= 1.35 {
        2
    } else if f >= 1.12 {
        1
    } else if f <= 0.72 {
        -2
    } else if f <= 0.9 {
        -1
    } else {
        0
    }
}

struct Sink {
    blocks: Vec<Block>,
    inl: Vec<Inl>,
    kind: PKind,
    at: BAttr,
    /// tamanho da letra do bloco (os trechos são relativos a ele)
    base: f32,
    /// âncoras soltas esperando o próximo parágrafo
    anchors: Vec<String>,
}

impl Sink {
    fn new(kind: PKind, at: BAttr, base: f32) -> Sink {
        Sink { blocks: Vec::new(), inl: Vec::new(), kind, at, base, anchors: Vec::new() }
    }
    fn push_text(&mut self, t: &str, style: Style, pre: bool) {
        let mut t: String = t.chars().filter(|&c| !c.is_control() || c == '\n' || c == '\t').collect();
        if !pre {
            let mut out = String::with_capacity(t.len());
            let mut space = match self.inl.last() {
                None | Some(Inl::Br) => true,
                Some(Inl::Text(p, _)) => p.ends_with(' '),
                _ => false,
            };
            for c in t.chars() {
                if c.is_whitespace() && c != '\u{a0}' && !('\u{2000}'..='\u{200a}').contains(&c) {
                    if !space {
                        out.push(' ');
                        space = true;
                    }
                } else {
                    out.push(c);
                    space = false;
                }
            }
            t = out;
        }
        if t.is_empty() {
            return;
        }
        if let Some(Inl::Text(p, s)) = self.inl.last_mut() {
            if *s == style {
                p.push_str(&t);
                return;
            }
        }
        self.inl.push(Inl::Text(t, style));
    }
    fn has_content(&self) -> bool {
        self.inl.iter().any(|i| match i {
            Inl::Text(t, _) => !t.trim().is_empty(),
            Inl::Img { .. } => true,
            _ => false,
        })
    }
    /// Fecha o parágrafo em andamento.
    fn flush(&mut self) {
        if !self.has_content() {
            // só âncoras: guardadas para o próximo parágrafo
            for i in self.inl.drain(..) {
                if let Inl::Anchor(a) = i {
                    self.anchors.push(a);
                }
            }
            return;
        }
        let mut inl = std::mem::take(&mut self.inl);
        if self.kind != PKind::Pre {
            if let Some(Inl::Text(t, _)) = inl.first_mut() {
                *t = t.trim_start().to_string();
            }
            while matches!(inl.last(), Some(Inl::Br)) {
                inl.pop();
            }
            if let Some(Inl::Text(t, _)) = inl.last_mut() {
                *t = t.trim_end().to_string();
            }
            inl.retain(|i| !matches!(i, Inl::Text(t, _) if t.is_empty()));
        }
        let mut pre: Vec<Inl> = self.anchors.drain(..).map(Inl::Anchor).collect();
        pre.extend(inl);
        let mut at = self.at.clone();
        // o id e a quebra ficam só no primeiro pedaço
        self.at.id = None;
        self.at.brk = false;
        if at.size == 0 && !matches!(self.kind, PKind::H(_)) {
            at.size = size_step(self.base);
        }
        self.blocks.push(Block::Para { kind: self.kind, at, inl: pre });
    }
    fn push_block(&mut self, b: Block) {
        self.flush();
        self.blocks.push(b);
    }
    /// Termina: devolve os blocos (âncoras soltas viram um parágrafo vazio).
    fn finish(mut self) -> Vec<Block> {
        self.flush();
        if !self.anchors.is_empty() {
            let inl = self.anchors.drain(..).map(Inl::Anchor).collect();
            self.blocks.push(Block::Para { kind: PKind::P, at: BAttr::default(), inl });
        }
        self.blocks
    }
}

/// Transforma a árvore de uma página em blocos saneados.
pub struct Sanitizer<'a> {
    pub sheet: &'a Sheet,
    pub res: &'a mut dyn Res,
    pub dropped: Dropped,
}

const FONT_SIZES: [f32; 7] = [0.63, 0.82, 1.0, 1.13, 1.5, 2.0, 3.0];

impl<'a> Sanitizer<'a> {
    pub fn new(sheet: &'a Sheet, res: &'a mut dyn Res) -> Self {
        Sanitizer { sheet, res, dropped: Dropped::default() }
    }

    /// Blocos do `<body>` (ou da página toda, se não houver body).
    pub fn page(&mut self, root: &El) -> Vec<Block> {
        let body = root.find("body").unwrap_or(root);
        let mut st = St::default();
        let css = self.css_of(body);
        self.apply(&mut st, body, &css);
        let mut sink = Sink::new(PKind::P, BAttr::default(), st.size);
        for k in &body.kids {
            self.walk(k, &st, &mut sink);
        }
        sink.finish()
    }

    fn css_of(&self, el: &El) -> Css {
        let classes: Vec<&str> = el.attr("class").map(|c| c.split_whitespace().collect()).unwrap_or_default();
        let mut c = self.sheet.for_el(el.local(), &classes);
        // atributos antigos (MOBI e HTML 3.2)
        if let Some(a) = el.attr("align") {
            decl(&mut c, "text-align", a);
        }
        if el.local() == "font" {
            if let Some(s) = el.attr("size") {
                let s = s.trim();
                let n: Option<i32> = if let Some(r) = s.strip_prefix('+') {
                    r.parse::<i32>().ok().map(|r| 3 + r)
                } else if s.starts_with('-') {
                    s.parse::<i32>().ok().map(|r| 3 + r)
                } else {
                    s.parse().ok()
                };
                if let Some(n) = n {
                    c.size = Some(FONT_SIZES[(n.clamp(1, 7) - 1) as usize]);
                }
            }
        }
        if el.local() == "p" {
            if let Some(w) = el.attr("width").and_then(len_em) {
                c.indent = Some(w);
            }
        }
        if el.attr("hidden").is_some() {
            c.hidden = Some(true);
        }
        if let Some(s) = el.attr("style") {
            c.merge(&inline_css(s));
        }
        c
    }

    fn apply(&mut self, st: &mut St, el: &El, css: &Css) {
        match el.local() {
            "b" | "strong" => st.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => st.italic = true,
            "u" | "ins" => st.underline = true,
            "s" | "strike" | "del" => st.strike = true,
            "sup" => st.vpos = 1,
            "sub" => st.vpos = -1,
            "code" | "tt" | "kbd" | "samp" => st.code = true,
            "small" => st.size *= 0.83,
            "big" => st.size *= 1.2,
            "center" => st.align = Align::Center,
            "th" => st.bold = true,
            "dt" => st.bold = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                st.bold = false; // o título já é negrito
                st.size = 1.0;
            }
            _ => {}
        }
        if let Some(b) = css.bold {
            if !matches!(el.local(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                st.bold = b;
            }
        }
        if let Some(v) = css.italic {
            st.italic = v;
        }
        if let Some(v) = css.underline {
            st.underline = v;
        }
        if let Some(v) = css.strike {
            st.strike = v;
        }
        if let Some(v) = css.vpos {
            st.vpos = v;
        }
        if let Some(v) = css.mono {
            st.code = st.code || v;
        }
        if let Some(v) = css.align {
            st.align = v;
        }
        if let Some(f) = css.size {
            if !matches!(el.local(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                st.size = (st.size * f).clamp(0.3, 5.0);
            }
        }
    }

    fn style(&self, st: &St, base: f32) -> Style {
        Style {
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            strike: st.strike,
            code: st.code && !st.pre,
            vpos: st.vpos,
            size: size_step(st.size / base.max(0.1)),
            link: st.link.clone(),
        }
    }

    fn battr(&mut self, el: &El, st: &St, css: &Css) -> BAttr {
        BAttr {
            id: el.attr("id").filter(|s| !s.trim().is_empty()).map(|i| self.res.id(i.trim())),
            align: match st.align {
                Align::Center | Align::Right => st.align,
                _ => Align::Auto,
            },
            indent: css.indent.filter(|v| v.abs() > 0.05),
            margin: css.margin.filter(|v| *v > 0.2).map(|v| v.min(8.0)),
            size: 0,
            brk: css.brk == Some(true),
        }
    }

    fn sub(&mut self, el: &El, st: &St, kind: PKind, at: BAttr) -> Vec<Block> {
        let mut sink = Sink::new(kind, at, st.size);
        for k in &el.kids {
            self.walk(k, st, &mut sink);
        }
        sink.finish()
    }

    fn walk(&mut self, n: &Node, st: &St, sink: &mut Sink) {
        let el = match n {
            Node::Text(t) => {
                let style = self.style(st, sink.base);
                sink.push_text(t, style, st.pre);
                return;
            }
            Node::El(e) => e,
        };
        let name = el.local();
        match name {
            "head" | "script" | "style" | "title" | "meta" | "link" | "base" | "noscript" | "template" | "iframe" | "object" | "embed" | "applet" | "map" | "area" | "frame" | "frameset" | "param" | "source" | "track" | "guide" => return,
            "audio" | "video" | "canvas" => {
                self.dropped.media += 1;
                return;
            }
            "input" | "button" | "select" | "textarea" | "keygen" | "output" => {
                self.dropped.forms += 1;
                return;
            }
            _ => {}
        }
        let css = self.css_of(el);
        if css.hidden == Some(true) {
            return;
        }
        let mut st2 = st.clone();
        self.apply(&mut st2, el, &css);
        match name {
            "a" => {
                let href = el
                    .attr("href")
                    .map(String::from)
                    .or_else(|| el.attr("filepos").and_then(|v| v.trim().trim_matches('"').parse::<u64>().ok()).map(|v| format!("#fp{v}")));
                if let Some(h) = href {
                    st2.link = self.res.link(h.trim());
                }
                if let Some(id) = el.attr("id").or(el.attr("name")).filter(|s| !s.trim().is_empty()) {
                    let g = self.res.id(id.trim());
                    sink.inl.push(Inl::Anchor(g));
                }
                for k in &el.kids {
                    self.walk(k, &st2, sink);
                }
                return;
            }
            "img" | "image" => {
                let src = el
                    .attr("src")
                    .or(el.attr("xlink:href"))
                    .or(el.attr("href"))
                    .map(String::from)
                    .or_else(|| el.attr("recindex").map(|r| format!("recindex:{}", r.trim().trim_matches('"'))));
                let alt = el.attr("alt").unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
                match src.and_then(|s| self.res.img(s.trim())) {
                    Some(img) => {
                        if let Some(id) = el.attr("id").filter(|s| !s.trim().is_empty()) {
                            let g = self.res.id(id.trim());
                            sink.inl.push(Inl::Anchor(g));
                        }
                        let style = self.style(&st2, sink.base);
                        sink.inl.push(Inl::Img { img, alt, style });
                    }
                    None => {
                        self.dropped.images += 1;
                        if !alt.is_empty() {
                            let style = self.style(&st2, sink.base);
                            sink.push_text(&format!("[{alt}]"), style, false);
                        }
                    }
                }
                return;
            }
            "br" => {
                sink.inl.push(Inl::Br);
                return;
            }
            "wbr" => return,
            "pagebreak" if el.name.starts_with("mbp:") => {
                sink.flush();
                sink.blocks.push(Block::Break);
                return;
            }
            "hr" => {
                sink.push_block(Block::Rule);
                return;
            }
            _ => {}
        }
        // id em elemento de linha vira âncora
        let inline_id = |s: &mut Self, sink: &mut Sink| {
            if let Some(id) = el.attr("id").filter(|s| !s.trim().is_empty()) {
                let g = s.res.id(id.trim());
                sink.inl.push(Inl::Anchor(g));
            }
        };
        match name {
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" | "dt" | "figcaption" | "caption" | "legend" | "summary" => {
                let kind = match name {
                    "pre" => PKind::Pre,
                    "figcaption" | "caption" => PKind::Caption,
                    h if h.starts_with('h') => PKind::H(h.as_bytes()[1] - b'0'),
                    _ => PKind::P,
                };
                if kind == PKind::Pre {
                    st2.pre = true;
                }
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let mut blocks = self.sub(el, &st2, kind, at);
                // âncoras pendentes do pai entram no começo
                if !sink.anchors.is_empty() {
                    if let Some(Block::Para { inl, .. }) = blocks.first_mut() {
                        let mut a: Vec<Inl> = sink.anchors.drain(..).map(Inl::Anchor).collect();
                        a.append(inl);
                        *inl = a;
                    }
                }
                sink.blocks.append(&mut blocks);
            }
            "blockquote" | "dd" => {
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let blocks = self.sub(el, &st2, PKind::P, BAttr { align: at.align, ..Default::default() });
                if !blocks.is_empty() {
                    sink.blocks.push(Block::Quote { at, blocks });
                }
            }
            "ul" | "ol" | "menu" | "dir" => {
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let mut items: Vec<Vec<Block>> = Vec::new();
                for k in &el.kids {
                    match k {
                        Node::El(li) if li.local() == "li" => {
                            let lcss = self.css_of(li);
                            if lcss.hidden == Some(true) {
                                continue;
                            }
                            let mut lst = st2.clone();
                            self.apply(&mut lst, li, &lcss);
                            let lat = BAttr { id: li.attr("id").filter(|s| !s.trim().is_empty()).map(|i| self.res.id(i.trim())), ..Default::default() };
                            let b = self.sub(li, &lst, PKind::P, lat);
                            items.push(b);
                        }
                        Node::Text(t) if t.trim().is_empty() => {}
                        other => {
                            // conteúdo fora de <li> (listas aninhadas mal formadas)
                            let mut s2 = Sink::new(PKind::P, BAttr::default(), st2.size);
                            self.walk(other, &st2, &mut s2);
                            let mut b = s2.finish();
                            if b.is_empty() {
                                continue;
                            }
                            match items.last_mut() {
                                Some(last) => last.append(&mut b),
                                None => items.push(b),
                            }
                        }
                    }
                }
                if !items.is_empty() {
                    let start = el.attr("start").and_then(|s| s.trim().parse().ok()).unwrap_or(1u32);
                    sink.blocks.push(Block::List { ordered: name == "ol", start, at, items });
                }
            }
            "li" => {
                // <li> sem lista: parágrafo
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let mut b = self.sub(el, &st2, PKind::P, at);
                sink.blocks.append(&mut b);
            }
            "table" => {
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let mut rows: Vec<Vec<Cell>> = Vec::new();
                let mut captions: Vec<Block> = Vec::new();
                self.table_rows(el, &st2, &mut rows, &mut captions);
                sink.blocks.append(&mut captions);
                let cells: usize = rows.iter().map(|r| r.len()).sum();
                if cells > 0 {
                    sink.blocks.push(Block::Table { at, rows });
                }
            }
            "div" | "section" | "article" | "header" | "footer" | "main" | "aside" | "nav" | "figure" | "address" | "center" | "body" | "html" | "#root" | "form" | "fieldset" | "details" | "hgroup" | "dl" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" => {
                let at = self.battr(el, &st2, &css);
                sink.flush();
                let blocks = self.sub(el, &st2, PKind::P, BAttr { align: at.align, ..Default::default() });
                let at = BAttr { align: Align::Auto, ..at };
                if blocks.is_empty() {
                    if let Some(id) = at.id {
                        sink.anchors.push(id);
                    }
                } else if at.is_plain() {
                    sink.blocks.extend(blocks);
                } else {
                    sink.blocks.push(Block::Div { at, blocks });
                }
            }
            "q" => {
                inline_id(self, sink);
                let style = self.style(&st2, sink.base);
                sink.push_text("“", style.clone(), st2.pre);
                for k in &el.kids {
                    self.walk(k, &st2, sink);
                }
                sink.push_text("”", style, st2.pre);
            }
            _ => {
                // elemento de linha (span, font, b, i, abbr...) ou desconhecido
                inline_id(self, sink);
                if css.brk == Some(true) && sink.has_content() {
                    sink.flush();
                    sink.at.brk = true;
                }
                for k in &el.kids {
                    self.walk(k, &st2, sink);
                }
            }
        }
    }

    fn table_rows(&mut self, el: &El, st: &St, rows: &mut Vec<Vec<Cell>>, captions: &mut Vec<Block>) {
        for c in el.children() {
            match c.local() {
                "thead" | "tbody" | "tfoot" => self.table_rows(c, st, rows, captions),
                "caption" => {
                    let mut st2 = st.clone();
                    let css = self.css_of(c);
                    self.apply(&mut st2, c, &css);
                    let at = self.battr(c, &st2, &css);
                    captions.extend(self.sub(c, &st2, PKind::Caption, at));
                }
                "tr" => {
                    let mut row = Vec::new();
                    let mut rst = st.clone();
                    let rcss = self.css_of(c);
                    if rcss.hidden == Some(true) {
                        continue;
                    }
                    self.apply(&mut rst, c, &rcss);
                    for cell in c.children() {
                        if !matches!(cell.local(), "td" | "th") || row.len() >= 200 {
                            continue;
                        }
                        let ccss = self.css_of(cell);
                        let mut cst = rst.clone();
                        self.apply(&mut cst, cell, &ccss);
                        let at = self.battr(cell, &cst, &ccss);
                        let blocks = self.sub(cell, &cst, PKind::P, BAttr::default());
                        let span = |a: &str| cell.attr(a).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(1).clamp(1, 50);
                        row.push(Cell { header: cell.local() == "th", colspan: span("colspan"), rowspan: span("rowspan"), at, blocks });
                    }
                    if !row.is_empty() && rows.len() < 20_000 {
                        rows.push(row);
                    }
                }
                _ => {}
            }
        }
    }
}

// ------------------------------------------------------------------ ajudantes

pub fn plain(inl: &[Inl]) -> String {
    let mut s = String::new();
    for i in inl {
        match i {
            Inl::Text(t, _) => s.push_str(t),
            Inl::Br => s.push(' '),
            _ => {}
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Primeiro título (h1-h6) dos blocos.
pub fn first_heading(blocks: &[Block]) -> Option<(u8, String)> {
    for b in blocks {
        match b {
            Block::Para { kind: PKind::H(n), inl, .. } => {
                let t = plain(inl);
                if !t.is_empty() {
                    return Some((*n, t));
                }
            }
            Block::Div { blocks, .. } => {
                if let Some(h) = first_heading(blocks) {
                    return Some(h);
                }
            }
            Block::Para { inl, .. } if !plain(inl).is_empty() => return None,
            _ => {}
        }
    }
    None
}

/// Visita todos os blocos (inclusive dentro de listas, citações e tabelas).
pub fn visit_mut(blocks: &mut [Block], f: &mut dyn FnMut(&mut Block)) {
    for b in blocks {
        f(b);
        match b {
            Block::List { items, .. } => {
                for it in items {
                    visit_mut(it, f);
                }
            }
            Block::Quote { blocks, .. } | Block::Div { blocks, .. } => visit_mut(blocks, f),
            Block::Table { rows, .. } => {
                for r in rows {
                    for c in r {
                        visit_mut(&mut c.blocks, f);
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn visit(blocks: &[Block], f: &mut dyn FnMut(&Block)) {
    for b in blocks {
        f(b);
        match b {
            Block::List { items, .. } => {
                for it in items {
                    visit(it, f);
                }
            }
            Block::Quote { blocks, .. } | Block::Div { blocks, .. } => visit(blocks, f),
            Block::Table { rows, .. } => {
                for r in rows {
                    for c in r {
                        visit(&c.blocks, f);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Ids definidos nos blocos (de bloco e âncoras).
pub fn ids(blocks: &[Block], out: &mut Vec<String>) {
    visit(blocks, &mut |b| {
        let (at, inl): (Option<&BAttr>, Option<&Vec<Inl>>) = match b {
            Block::Para { at, inl, .. } => (Some(at), Some(inl)),
            Block::List { at, .. } | Block::Quote { at, .. } | Block::Div { at, .. } | Block::Table { at, .. } => (Some(at), None),
            _ => (None, None),
        };
        if let Some(id) = at.and_then(|a| a.id.clone()) {
            out.push(id);
        }
        if let Some(inl) = inl {
            for i in inl {
                if let Inl::Anchor(a) = i {
                    out.push(a.clone());
                }
            }
        }
        if let Block::Table { rows, .. } = b {
            for r in rows {
                for c in r {
                    if let Some(id) = &c.at.id {
                        out.push(id.clone());
                    }
                }
            }
        }
    });
}

/// Troca/tira links internos: `f` recebe o alvo (sem `#`) e devolve o novo.
pub fn map_links(blocks: &mut [Block], f: &mut dyn FnMut(&str) -> Option<String>) {
    visit_mut(blocks, &mut |b| {
        if let Block::Para { inl, .. } = b {
            for i in inl.iter_mut() {
                let st = match i {
                    Inl::Text(_, s) | Inl::Img { style: s, .. } => s,
                    _ => continue,
                };
                if let Some(l) = st.link.clone() {
                    if let Some(id) = l.strip_prefix('#') {
                        st.link = f(id).map(|n| format!("#{n}"));
                    }
                }
            }
        }
    });
}

/// Imagens usadas, na ordem em que aparecem.
pub fn images_used(blocks: &[Block], out: &mut Vec<usize>) {
    visit(blocks, &mut |b| {
        if let Block::Para { inl, .. } = b {
            for i in inl {
                if let Inl::Img { img, .. } = i {
                    out.push(*img);
                }
            }
        }
    });
}

/// Tem algum texto?
pub fn has_text(blocks: &[Block]) -> bool {
    let mut t = false;
    visit(blocks, &mut |b| {
        if let Block::Para { inl, .. } = b {
            if inl.iter().any(|i| matches!(i, Inl::Text(s, _) if !s.trim().is_empty())) {
                t = true;
            }
        }
    });
    t
}

/// Separa em capítulos nas quebras de página do nível de cima.
pub fn split_breaks(blocks: Vec<Block>) -> Vec<Vec<Block>> {
    let mut out: Vec<Vec<Block>> = vec![Vec::new()];
    for b in blocks {
        let brk = match &b {
            Block::Break => {
                out.push(Vec::new());
                continue;
            }
            Block::Para { at, .. } | Block::List { at, .. } | Block::Quote { at, .. } | Block::Div { at, .. } | Block::Table { at, .. } => at.brk,
            Block::Rule => false,
        };
        if brk && out.last().is_some_and(|c| has_text(c)) {
            out.push(Vec::new());
        }
        out.last_mut().unwrap().push(b);
    }
    out.retain(|c| !c.is_empty());
    out
}

// ------------------------------------------------------------------ escrita (XHTML)

pub fn esc(t: &str) -> String {
    let mut s = String::with_capacity(t.len() + 8);
    for c in t.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '"' => s.push_str("&quot;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => s.push(c),
        }
    }
    s
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// XHTML do EPUB.
    Epub,
    /// HTML de uma página só (imagens embutidas).
    Html,
    /// HTML antigo do Kindle (MOBI 6/KF7).
    Mobi,
}

/// Escreve blocos como (X)HTML. No MOBI, guarda onde ficou cada âncora e
/// onde estão os `filepos` a preencher.
pub struct Writer<'a> {
    pub mode: Mode,
    pub out: String,
    /// Link interno (id sem `#`) → href final (EPUB/HTML).
    pub href: &'a dyn Fn(&str) -> String,
    /// Imagem → `src` (EPUB/HTML) ou número do registro (MOBI).
    pub src: &'a dyn Fn(usize) -> String,
    /// MOBI: id → posição em bytes.
    pub anchors: HashMap<String, usize>,
    /// MOBI: (posição dos 10 dígitos, id alvo).
    pub fileposes: Vec<(usize, String)>,
}

const SIZE_EM: [&str; 6] = ["0.75em", "0.875em", "1em", "1.15em", "1.4em", "1.75em"];
const SIZE_FONT: [&str; 6] = ["1", "2", "3", "4", "5", "6"];

impl<'a> Writer<'a> {
    pub fn new(mode: Mode, href: &'a dyn Fn(&str) -> String, src: &'a dyn Fn(usize) -> String) -> Self {
        Writer { mode, out: String::new(), href, src, anchors: HashMap::new(), fileposes: Vec::new() }
    }

    fn mark(&mut self, id: &str) {
        self.anchors.entry(id.to_string()).or_insert(self.out.len());
    }

    fn id_attr(&mut self, at: &BAttr) -> String {
        match &at.id {
            Some(id) if self.mode == Mode::Mobi => {
                let id = id.clone();
                self.mark(&id);
                String::new()
            }
            Some(id) => format!(" id=\"{}\"", esc(id)),
            None => String::new(),
        }
    }

    fn style_attr(&self, at: &BAttr, heading: bool) -> String {
        let mut st = Vec::new();
        match at.align {
            Align::Center => st.push("text-align:center".to_string()),
            Align::Right => st.push("text-align:right".to_string()),
            _ => {}
        }
        if let Some(i) = at.indent {
            st.push(format!("text-indent:{:.2}em", i));
        }
        if let Some(m) = at.margin {
            st.push(format!("margin-left:{:.2}em", m));
        }
        if at.size != 0 && !heading {
            st.push(format!("font-size:{}", SIZE_EM[(at.size.clamp(-2, 3) + 2) as usize]));
        }
        if at.brk {
            st.push("page-break-before:always".into());
        }
        if st.is_empty() {
            String::new()
        } else {
            format!(" style=\"{}\"", st.join(";"))
        }
    }

    fn mobi_attrs(&self, at: &BAttr) -> String {
        let mut s = String::new();
        match at.align {
            Align::Center => s.push_str(" align=\"center\""),
            Align::Right => s.push_str(" align=\"right\""),
            _ => {}
        }
        if let Some(i) = at.indent {
            let pt = (i * 12.0).round() as i32;
            s.push_str(&format!(" width=\"{pt}pt\""));
        }
        s
    }

    fn open_link(&mut self, l: &str) {
        if let Some(id) = l.strip_prefix('#') {
            if self.mode == Mode::Mobi {
                self.out.push_str("<a filepos=");
                self.fileposes.push((self.out.len(), id.to_string()));
                self.out.push_str("0000000000>");
            } else {
                let h = (self.href)(id);
                self.out.push_str(&format!("<a href=\"{}\">", esc(&h)));
            }
        } else {
            self.out.push_str(&format!("<a href=\"{}\">", esc(l)));
        }
    }

    pub fn inlines(&mut self, inl: &[Inl], pre: bool) {
        let mobi = self.mode == Mode::Mobi;
        let close_br = if mobi { "<br/>" } else { "<br/>" };
        for i in inl {
            match i {
                Inl::Br => self.out.push_str(close_br),
                Inl::Anchor(a) => {
                    if mobi {
                        self.mark(a);
                    } else {
                        self.out.push_str(&format!("<a id=\"{}\"></a>", esc(a)));
                    }
                }
                Inl::Text(t, s) | Inl::Img { style: s, alt: t, .. } => {
                    let mut close: Vec<&str> = Vec::new();
                    if let Some(l) = &s.link {
                        self.open_link(l);
                        close.push("</a>");
                    }
                    let tags: [(bool, &str, &str); 5] = [(s.bold, "<b>", "</b>"), (s.italic, "<i>", "</i>"), (s.underline, "<u>", "</u>"), (s.strike, "<s>", "</s>"), (s.code, "<code>", "</code>")];
                    for (on, o, c) in tags {
                        if on {
                            self.out.push_str(o);
                            close.push(c);
                        }
                    }
                    if s.vpos != 0 {
                        self.out.push_str(if s.vpos > 0 { "<sup>" } else { "<sub>" });
                        close.push(if s.vpos > 0 { "</sup>" } else { "</sub>" });
                    }
                    if s.size != 0 {
                        let k = (s.size.clamp(-2, 3) + 2) as usize;
                        if mobi {
                            self.out.push_str(&format!("<font size=\"{}\">", SIZE_FONT[k]));
                            close.push("</font>");
                        } else {
                            self.out.push_str(&format!("<span style=\"font-size:{}\">", SIZE_EM[k]));
                            close.push("</span>");
                        }
                    }
                    match i {
                        Inl::Img { img, alt, .. } => {
                            let src = (self.src)(*img);
                            if mobi {
                                self.out.push_str(&format!("<img recindex=\"{src}\" alt=\"{}\"/>", esc(alt)));
                            } else {
                                self.out.push_str(&format!("<img src=\"{}\" alt=\"{}\"/>", esc(&src), esc(alt)));
                            }
                        }
                        _ => {
                            if pre && mobi {
                                // o Kindle antigo não tem <pre>: espaços fixos e quebras
                                let mut first = true;
                                for line in t.split('\n') {
                                    if !first {
                                        self.out.push_str("<br/>");
                                    }
                                    first = false;
                                    let lead = line.len() - line.trim_start_matches(' ').len();
                                    self.out.push_str(&"&#160;".repeat(lead));
                                    self.out.push_str(&esc(&line[lead..]));
                                }
                            } else {
                                self.out.push_str(&esc(t));
                            }
                        }
                    }
                    for c in close.iter().rev() {
                        self.out.push_str(c);
                    }
                }
            }
        }
    }

    /// Item de lista ou célula com um parágrafo simples: o texto vai direto.
    fn simple_inline(blocks: &[Block]) -> Option<&Vec<Inl>> {
        match blocks {
            [Block::Para { kind: PKind::P, at, inl }] if at.is_plain() => Some(inl),
            _ => None,
        }
    }

    pub fn blocks(&mut self, blocks: &[Block]) {
        for b in blocks {
            self.block(b);
        }
    }

    fn block(&mut self, b: &Block) {
        let mobi = self.mode == Mode::Mobi;
        let nl = if mobi { "" } else { "\n" };
        match b {
            Block::Para { kind, at, inl } => {
                if mobi && at.brk {
                    self.out.push_str("<mbp:pagebreak/>");
                }
                let heading = matches!(kind, PKind::H(_));
                let (open, close) = match kind {
                    PKind::P => ("p".to_string(), "p"),
                    PKind::H(n) => (format!("h{}", n.clamp(&1, &6)), ""),
                    PKind::Pre if mobi => ("p".to_string(), "p"),
                    PKind::Pre => ("pre".to_string(), "pre"),
                    PKind::Caption => ("p".to_string(), "p"),
                };
                let id = self.id_attr(at);
                let attrs = if mobi {
                    let mut at2 = at.clone();
                    if *kind == PKind::Caption {
                        at2.align = Align::Center;
                    }
                    self.mobi_attrs(&at2)
                } else {
                    let cls = if *kind == PKind::Caption { " class=\"legenda\"" } else { "" };
                    format!("{cls}{}", self.style_attr(at, heading))
                };
                self.out.push_str(&format!("<{open}{id}{attrs}>"));
                let font = mobi && at.size != 0 && !heading;
                if font {
                    self.out.push_str(&format!("<font size=\"{}\">", SIZE_FONT[(at.size.clamp(-2, 3) + 2) as usize]));
                }
                if mobi && *kind == PKind::Pre {
                    self.out.push_str("<tt>");
                }
                if mobi && *kind == PKind::Caption {
                    self.out.push_str("<i>");
                }
                self.inlines(inl, *kind == PKind::Pre);
                if mobi && *kind == PKind::Caption {
                    self.out.push_str("</i>");
                }
                if mobi && *kind == PKind::Pre {
                    self.out.push_str("</tt>");
                }
                if font {
                    self.out.push_str("</font>");
                }
                let close = if close.is_empty() { open.clone() } else { close.to_string() };
                self.out.push_str(&format!("</{close}>{nl}"));
            }
            Block::List { ordered, start, at, items } => {
                if mobi && at.brk {
                    self.out.push_str("<mbp:pagebreak/>");
                }
                let tag = if *ordered { "ol" } else { "ul" };
                let id = self.id_attr(at);
                let st = if *ordered && *start != 1 { format!(" start=\"{start}\"") } else { String::new() };
                let style = if mobi { String::new() } else { self.style_attr(at, false) };
                self.out.push_str(&format!("<{tag}{id}{st}{style}>{nl}"));
                for it in items {
                    self.out.push_str("<li>");
                    if let Some(inl) = Self::simple_inline(it) {
                        self.inlines(inl, false);
                    } else {
                        self.blocks(it);
                    }
                    self.out.push_str(&format!("</li>{nl}"));
                }
                self.out.push_str(&format!("</{tag}>{nl}"));
            }
            Block::Quote { at, blocks } => {
                if mobi && at.brk {
                    self.out.push_str("<mbp:pagebreak/>");
                }
                let id = self.id_attr(at);
                let style = if mobi { String::new() } else { self.style_attr(&BAttr { margin: None, ..at.clone() }, false) };
                self.out.push_str(&format!("<blockquote{id}{style}>{nl}"));
                self.blocks(blocks);
                self.out.push_str(&format!("</blockquote>{nl}"));
            }
            Block::Div { at, blocks } => {
                if mobi {
                    if at.brk {
                        self.out.push_str("<mbp:pagebreak/>");
                    }
                    if let Some(id) = &at.id {
                        let id = id.clone();
                        self.mark(&id);
                    }
                    if at.margin.is_some_and(|m| m >= 1.0) {
                        self.out.push_str("<blockquote>");
                        self.blocks(blocks);
                        self.out.push_str("</blockquote>");
                    } else {
                        self.blocks(blocks);
                    }
                } else {
                    let id = self.id_attr(at);
                    let style = self.style_attr(at, false);
                    self.out.push_str(&format!("<div{id}{style}>{nl}"));
                    self.blocks(blocks);
                    self.out.push_str(&format!("</div>{nl}"));
                }
            }
            Block::Table { at, rows } => {
                if mobi && at.brk {
                    self.out.push_str("<mbp:pagebreak/>");
                }
                let id = self.id_attr(at);
                // página única (vai também para o LibreOffice, que ignora bordas em CSS)
                let border = if self.mode == Mode::Html { " border=\"1\" cellpadding=\"4\" cellspacing=\"0\"" } else { "" };
                self.out.push_str(&format!("<table{id}{border}>{nl}"));
                for r in rows {
                    self.out.push_str("<tr>");
                    for c in r {
                        let tag = if c.header { "th" } else { "td" };
                        let cid = self.id_attr(&c.at);
                        let mut a = String::new();
                        if c.colspan > 1 {
                            a += &format!(" colspan=\"{}\"", c.colspan);
                        }
                        if c.rowspan > 1 {
                            a += &format!(" rowspan=\"{}\"", c.rowspan);
                        }
                        let cat = BAttr { id: None, ..c.at.clone() };
                        a += &if mobi { self.mobi_attrs(&cat) } else { self.style_attr(&cat, false) };
                        self.out.push_str(&format!("<{tag}{cid}{a}>"));
                        if let Some(inl) = Self::simple_inline(&c.blocks) {
                            self.inlines(inl, false);
                        } else {
                            self.blocks(&c.blocks);
                        }
                        self.out.push_str(&format!("</{tag}>"));
                    }
                    self.out.push_str(&format!("</tr>{nl}"));
                }
                self.out.push_str(&format!("</table>{nl}"));
            }
            Block::Rule => self.out.push_str(&format!("<hr/>{nl}")),
            Block::Break => {
                if mobi {
                    self.out.push_str("<mbp:pagebreak/>");
                } else {
                    self.out.push_str(&format!("<div style=\"page-break-before:always\"></div>{nl}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::doc::safe_url;

    struct R;
    impl Res for R {
        fn link(&mut self, h: &str) -> Option<String> {
            if let Some(f) = h.strip_prefix('#') {
                Some(format!("#x{f}"))
            } else {
                safe_url(h)
            }
        }
        fn img(&mut self, s: &str) -> Option<usize> {
            (s == "a.png").then_some(0)
        }
        fn id(&mut self, raw: &str) -> String {
            format!("x{raw}")
        }
    }

    fn run(src: &str, css: &str) -> Vec<Block> {
        let p = parse(src);
        let mut sheet = Sheet::default();
        sheet.add(css);
        for c in &p.css {
            sheet.add(c);
        }
        let mut r = R;
        let mut s = Sanitizer::new(&sheet, &mut r);
        s.page(&p.root)
    }

    #[test]
    fn tag_soup_and_styles() {
        let b = run(
            r##"<html><head><style>.neg{font-weight:bold} p.c{text-align:center}</style><script>alert(1)</script></head>
            <body><p class="c">Olá <span class="neg">mundo</span><p>Segundo &amp; <a href="javascript:x()">mau</a> <a href="#n1">bom</a>
            <ul><li>um<li>dois</ul><img src="a.png" alt="foto"><img src="http://x/y.png" alt="fora"><div id="n1"></div><p>fim</body>"##,
            "",
        );
        let Block::Para { at, inl, .. } = &b[0] else { panic!("{b:?}") };
        assert_eq!(at.align, Align::Center);
        assert!(matches!(&inl[1], Inl::Text(t, s) if t == "mundo" && s.bold));
        let Block::Para { inl, .. } = &b[1] else { panic!() };
        assert_eq!(plain(inl), "Segundo & mau bom");
        assert!(inl.iter().all(|i| !matches!(i, Inl::Text(_, s) if s.link.as_deref().is_some_and(|l| l.contains("javascript")))));
        assert!(matches!(inl.last(), Some(Inl::Text(t, s)) if t == "bom" && s.link.as_deref() == Some("#xn1")));
        let Block::List { items, .. } = &b[2] else { panic!("{b:?}") };
        assert_eq!(items.len(), 2);
        // imagem de dentro entra; a de fora vira o texto alternativo
        let Block::Para { inl, .. } = &b[3] else { panic!("{b:?}") };
        assert!(matches!(inl[0], Inl::Img { img: 0, .. }));
        assert!(plain(inl).contains("[fora]"));
        // o id da div vazia vai para o próximo parágrafo
        let Block::Para { inl, .. } = &b[4] else { panic!("{b:?}") };
        assert!(matches!(&inl[0], Inl::Anchor(a) if a == "xn1"));
        let mut w = Writer::new(Mode::Epub, &|i| format!("#{i}"), &|_| "img.png".into());
        w.blocks(&b);
        assert!(!w.out.contains("script") && !w.out.contains("javascript"));
        assert!(w.out.contains("<b>mundo</b>"));
    }

    #[test]
    fn mobi_writer_marks_positions() {
        let b = run(r##"<p id="a">um</p><mbp:pagebreak/><p><a href="#a">volta</a></p>"##, "");
        assert_eq!(split_breaks(b.clone()).len(), 2);
        let mut w = Writer::new(Mode::Mobi, &|i| i.to_string(), &|i| format!("{:05}", i + 1));
        w.blocks(&b);
        assert_eq!(w.anchors["xa"], 0);
        assert_eq!(w.fileposes.len(), 1);
        assert!(w.out.contains("<mbp:pagebreak/>"));
    }
}
