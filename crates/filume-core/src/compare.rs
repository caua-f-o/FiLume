//! Comparação de PDFs: texto, formatação, imagens, cores e demais diferenças visuais.
//!
//! Etapas:
//! 1. Impressão digital de cada página (qpdf): páginas idênticas nos dois
//!    arquivos são reconhecidas sem renderizar nada.
//! 2. Texto com atributos de todas as páginas, quebrado em palavras e sinais.
//! 3. Diferença global de palavras (o texto pode mudar de página à vontade).
//! 4. Alinhamento das páginas pelas palavras em comum (mais impressão digital e
//!    miniatura para páginas sem texto): páginas inseridas, excluídas e movidas.
//! 5. Para cada par de páginas diferente: renderização e diferença de pixels em
//!    paralelo, ignorando o texto já explicado pelas etapas anteriores, e
//!    classificação de cada região (imagem, cor, elemento gráfico).

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

pub const CANCELLED: &str = "Comparação cancelada";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Fast,
    Normal,
    High,
}

impl Quality {
    pub fn dpi(self) -> f64 {
        match self {
            Quality::Fast => 72.0,
            Quality::Normal => 100.0,
            Quality::High => 150.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensitivity {
    Low,
    Normal,
    High,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub quality: Quality,
    pub sensitivity: Sensitivity,
    pub text: bool,
    pub format: bool,
    pub visual: bool,
    pub ignore_case: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { quality: Quality::Normal, sensitivity: Sensitivity::Normal, text: true, format: true, visual: true, ignore_case: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Inserted,
    Deleted,
    Replaced,
    Moved,
    Format,
    Image,
    Color,
    Graphic,
    PageInserted,
    PageDeleted,
    PageMoved,
    PageSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Text,
    Format,
    Image,
    Color,
    Graphic,
    Page,
}

impl Kind {
    pub fn category(self) -> Category {
        match self {
            Kind::Inserted | Kind::Deleted | Kind::Replaced | Kind::Moved => Category::Text,
            Kind::Format => Category::Format,
            Kind::Image => Category::Image,
            Kind::Color => Category::Color,
            Kind::Graphic => Category::Graphic,
            Kind::PageInserted | Kind::PageDeleted | Kind::PageMoved | Kind::PageSize => Category::Page,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Inserted => "Texto inserido",
            Kind::Deleted => "Texto excluído",
            Kind::Replaced => "Texto alterado",
            Kind::Moved => "Texto movido",
            Kind::Format => "Formatação",
            Kind::Image => "Imagem",
            Kind::Color => "Cor",
            Kind::Graphic => "Elemento gráfico",
            Kind::PageInserted => "Página inserida",
            Kind::PageDeleted => "Página excluída",
            Kind::PageMoved => "Página movida",
            Kind::PageSize => "Tamanho da página",
        }
    }
}

impl Category {
    pub const ALL: [Category; 6] = [Category::Text, Category::Format, Category::Image, Category::Color, Category::Graphic, Category::Page];
    pub fn label(self) -> &'static str {
        match self {
            Category::Text => "Texto",
            Category::Format => "Formatação",
            Category::Image => "Imagens",
            Category::Color => "Cores",
            Category::Graphic => "Gráficos",
            Category::Page => "Páginas",
        }
    }
}

/// Uma diferença. Retângulos normalizados (0..1, origem no canto superior
/// esquerdo da página exibida) em cada documento.
#[derive(Clone, Debug)]
pub struct Change {
    pub kind: Kind,
    pub page_a: Option<usize>,
    pub page_b: Option<usize>,
    pub rects_a: Vec<[f32; 4]>,
    pub rects_b: Vec<[f32; 4]>,
    pub text_a: String,
    pub text_b: String,
    pub detail: String,
    /// Índice em `Report::pairs`.
    pub pair: usize,
}

/// Linha da visualização lado a lado.
#[derive(Clone, Debug)]
pub struct PagePair {
    pub a: Option<usize>,
    pub b: Option<usize>,
    pub moved: bool,
    /// Mesma impressão digital: nem foi renderizada.
    pub same_fingerprint: bool,
    pub changes: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub seconds: f64,
    pub identical_pages: usize,
    pub rendered_pairs: usize,
    /// páginas cujo conteúdo só mudou de lugar (refluxo), sem renderizar
    pub reflowed_pages: usize,
    pub words_a: usize,
    pub words_b: usize,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub pages_a: usize,
    pub pages_b: usize,
    pub pairs: Vec<PagePair>,
    pub changes: Vec<Change>,
    pub stats: Stats,
}

impl Report {
    pub fn count(&self, c: Category) -> usize {
        self.changes.iter().filter(|x| x.kind.category() == c).count()
    }
}

pub struct Input<'a> {
    pub path: &'a Path,
    pub password: Option<&'a str>,
}

// --------------------------------------------------------------------------- texto

#[derive(Clone, Copy)]
struct Tok {
    hash: u64,
    page: u32,
    r0: u32,
    rn: u16,
    t0: u32,
    tn: u16,
    punct: bool,
    font: u32,
    size: f32,
    color: u32,
    weight: i32,
}

#[derive(Default)]
struct Side {
    toks: Vec<Tok>,
    rects: Vec<[f32; 4]>,
    text: String,
    fonts: Vec<String>,
    font_ids: HashMap<String, u32>,
    /// faixa de tokens de cada página
    pages: Vec<(usize, usize)>,
}

impl Side {
    fn tok_text(&self, t: &Tok) -> &str {
        &self.text[t.t0 as usize..t.t0 as usize + t.tn as usize]
    }
    fn tok_rects(&self, t: &Tok) -> &[[f32; 4]] {
        &self.rects[t.r0 as usize..t.r0 as usize + t.rn as usize]
    }
    fn join(&self, r: std::ops::Range<usize>) -> String {
        let mut s = String::new();
        for t in &self.toks[r] {
            if !s.is_empty() && !t.punct {
                s.push(' ');
            }
            s.push_str(self.tok_text(t));
            if s.len() > 600 {
                s.push('…');
                break;
            }
        }
        s
    }
}

fn fnv(h: &mut u64, c: char) {
    for b in (c as u32).to_le_bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

/// Acrescenta `c` normalizado ao hash (aspas, travessões e ligaduras unificados).
fn hash_norm(h: &mut u64, c: char, ignore_case: bool) {
    let push = |h: &mut u64, c: char| {
        if ignore_case {
            for l in c.to_lowercase() {
                fnv(h, l)
            }
        } else {
            fnv(h, c)
        }
    };
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{2032}' | '`' | '´' => push(h, '\''),
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => push(h, '"'),
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => push(h, '-'),
        '\u{FB00}' => "ff".chars().for_each(|c| push(h, c)),
        '\u{FB01}' => "fi".chars().for_each(|c| push(h, c)),
        '\u{FB02}' => "fl".chars().for_each(|c| push(h, c)),
        '\u{FB03}' => "ffi".chars().for_each(|c| push(h, c)),
        '\u{FB04}' => "ffl".chars().for_each(|c| push(h, c)),
        _ => push(h, c),
    }
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

struct Builder {
    hash: u64,
    t0: usize,
    rects: Vec<[f32; 4]>,
    first: RichChar,
}

fn extract_page(doc: &PdfDoc, page: usize, side: &mut Side, ignore_case: bool) {
    let start = side.toks.len();
    let (chars, fonts) = doc.page_rich_text(page).unwrap_or_default();
    let fmap: Vec<u32> = fonts
        .iter()
        .map(|f| {
            let n = side.fonts.len() as u32;
            *side.font_ids.entry(f.clone()).or_insert_with(|| {
                side.fonts.push(f.clone());
                n
            })
        })
        .collect();
    let mut cur: Option<Builder> = None;
    let finish = |side: &mut Side, b: Builder, punct: bool| {
        let r0 = side.rects.len();
        side.rects.extend_from_slice(&b.rects);
        let f = b.first;
        side.toks.push(Tok {
            hash: b.hash | 1,
            page: page as u32,
            r0: r0 as u32,
            rn: b.rects.len().min(u16::MAX as usize) as u16,
            t0: b.t0 as u32,
            tn: (side.text.len() - b.t0).min(u16::MAX as usize) as u16,
            punct,
            font: if f.font >= 0 { fmap.get(f.font as usize).copied().unwrap_or(u32::MAX) } else { u32::MAX },
            size: f.size,
            color: f.color,
            weight: f.weight,
        });
    };
    let add_rect = |rects: &mut Vec<[f32; 4]>, r: Option<[f32; 4]>| {
        let Some(r) = r else { return };
        if let Some(last) = rects.last_mut() {
            let cy = (r[1] + r[3]) * 0.5;
            if cy >= last[1] && cy <= last[3] && r[0] >= last[0] - 0.002 {
                *last = union(*last, r);
                return;
            }
        }
        rects.push(r);
    };
    for (idx, &c) in chars.iter().enumerate() {
        let ch = c.ch;
        if ch == '\u{2}' || ch == '\u{AD}' {
            continue; // hífen de quebra: a palavra continua na linha seguinte
        }
        // números com separadores (1.250.000, 3,14, 12/05/2026, 10:30) ficam inteiros
        let in_number = matches!(ch, '.' | ',' | '/' | ':')
            && cur.as_ref().is_some_and(|b| side.text[b.t0..].chars().last().is_some_and(|l| l.is_ascii_digit()))
            && chars.get(idx + 1).is_some_and(|n| n.ch.is_ascii_digit());
        if ch.is_alphanumeric() || in_number {
            let b = cur.get_or_insert_with(|| Builder { hash: 0xcbf29ce484222325, t0: side.text.len(), rects: Vec::new(), first: c });
            hash_norm(&mut b.hash, ch, ignore_case);
            side.text.push(ch);
            add_rect(&mut b.rects, c.rect);
            continue;
        }
        if let Some(b) = cur.take() {
            finish(side, b, false);
        }
        if ch.is_whitespace() || ch.is_control() || c.rect.is_none() || ch == '\u{FFFD}' || ch == '\u{FFFE}' {
            continue;
        }
        let mut b = Builder { hash: 0x84222325cbf29ce4, t0: side.text.len(), rects: Vec::new(), first: c };
        hash_norm(&mut b.hash, ch, false);
        side.text.push(ch);
        add_rect(&mut b.rects, c.rect);
        finish(side, b, true);
    }
    if let Some(b) = cur.take() {
        finish(side, b, false);
    }
    side.pages.push((start, side.toks.len()));
}

/// Blocos iguais (iA, iB, len) entre duas sequências.
fn diff_blocks(a: &[u64], b: &[u64]) -> Vec<(usize, usize, usize)> {
    let mut n = 0i32;
    let p = unsafe { ffi::fl_diff_u64(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, &mut n) };
    if p.is_null() {
        return Vec::new();
    }
    let raw = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize * 3) };
    let out = raw.chunks(3).map(|c| (c[0] as usize, c[1] as usize, c[2] as usize)).collect();
    unsafe { ffi::fl_free(p as *mut _) };
    out
}

// --------------------------------------------------------------------------- fontes

struct FontInfo {
    family: String,
    bold: bool,
    italic: bool,
    display: String,
}

fn font_info(raw: &str) -> FontInfo {
    let low = raw.to_lowercase();
    let bold = ["bold", "black", "heavy", "semibold", "demi"].iter().any(|w| low.contains(w));
    let italic = low.contains("italic") || low.contains("oblique");
    let base = low.split(['-', ',']).next().unwrap_or("");
    let mut fam: String = base.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    for suf in ["psmt", "mt", "ps"] {
        if fam.len() > suf.len() + 2 && fam.ends_with(suf) {
            fam.truncate(fam.len() - suf.len());
            break;
        }
    }
    for w in ["bolditalic", "semibold", "bold", "italic", "oblique", "regular", "medium", "light", "black", "heavy", "roman", "book"] {
        if fam.len() > w.len() + 2 && fam.ends_with(w) {
            fam.truncate(fam.len() - w.len());
        }
    }
    let display = raw.split(['-', ',']).next().unwrap_or(raw).trim_end_matches("MT").trim_end_matches("PS").to_string();
    FontInfo { family: fam, bold, italic, display: if display.is_empty() { raw.to_string() } else { display } }
}

fn hex(c: u32) -> String {
    format!("#{:06X}", c >> 8)
}

fn color_dist(a: u32, b: u32) -> i32 {
    (0..3).map(|k| (((a >> (24 - 8 * k)) & 255) as i32 - ((b >> (24 - 8 * k)) & 255) as i32).abs()).max().unwrap_or(0)
}

/// Descrição da mudança de formatação entre dois tokens iguais (vazia = nenhuma).
fn format_delta(sa: &Side, ta: &Tok, fa: &[FontInfo], sb: &Side, tb: &Tok, fb: &[FontInfo]) -> String {
    let _ = (sa, sb);
    let mut parts: Vec<String> = Vec::new();
    let ia = fa.get(ta.font as usize);
    let ib = fb.get(tb.font as usize);
    if let (Some(x), Some(y)) = (ia, ib) {
        if x.family != y.family {
            parts.push(format!("fonte {} → {}", x.display, y.display));
        }
        let ba = x.bold || ta.weight >= 600;
        let bb = y.bold || tb.weight >= 600;
        if ba != bb {
            parts.push(if bb { "negrito aplicado".into() } else { "negrito removido".into() });
        }
        if x.italic != y.italic {
            parts.push(if y.italic { "itálico aplicado".into() } else { "itálico removido".into() });
        }
    }
    if ta.size > 0.0 && tb.size > 0.0 {
        let d = (ta.size - tb.size).abs();
        if d > 0.45 && d / ta.size.max(tb.size) > 0.04 {
            parts.push(format!("tamanho {:.1} → {:.1} pt", ta.size, tb.size).replace(".0 ", " ").replace('.', ","));
        }
    }
    if color_dist(ta.color, tb.color) > 48 {
        parts.push(format!("cor {} → {}", hex(ta.color), hex(tb.color)));
    }
    parts.join("; ")
}

// --------------------------------------------------------------------------- alinhamento

/// Maior cadeia crescente (em A e em B) de pares candidatos com peso máximo.
fn chain(mut c: Vec<(usize, usize, f32)>, nb: usize) -> Vec<(usize, usize)> {
    if c.is_empty() {
        return Vec::new();
    }
    c.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.cmp(&x.1)));
    // Fenwick de máximo sobre j: (valor, índice)
    let mut tree = vec![(0f32, usize::MAX); nb + 1];
    let mut best = vec![0f32; c.len()];
    let mut prev = vec![usize::MAX; c.len()];
    for (k, &(_, j, w)) in c.iter().enumerate() {
        let (mut v, mut arg) = (0f32, usize::MAX);
        let mut q = j; // prefixo j' < j  -> índices 1..=j
        while q > 0 {
            if tree[q].0 > v {
                v = tree[q].0;
                arg = tree[q].1;
            }
            q &= q - 1;
        }
        best[k] = v + w;
        prev[k] = arg;
        let mut u = j + 1;
        while u <= nb {
            if tree[u].0 < best[k] {
                tree[u] = (best[k], k);
            }
            u += u & u.wrapping_neg();
        }
    }
    let mut k = (0..c.len()).max_by(|&x, &y| best[x].total_cmp(&best[y])).unwrap();
    let mut out = Vec::new();
    while k != usize::MAX {
        out.push((c[k].0, c[k].1));
        k = prev[k];
    }
    out.reverse();
    out
}

/// Preenche a lacuna entre âncoras: mesma quantidade de páginas -> pares na
/// ordem; senão, pareia pelo melhor peso e o resto fica sem par.
fn fill_gap(ga: &[usize], gb: &[usize], score: &dyn Fn(usize, usize) -> f32, out: &mut Vec<(Option<usize>, Option<usize>)>) {
    if ga.is_empty() || gb.is_empty() {
        out.extend(ga.iter().map(|&i| (Some(i), None)));
        out.extend(gb.iter().map(|&j| (None, Some(j))));
        return;
    }
    if ga.len() == gb.len() {
        out.extend(ga.iter().zip(gb).map(|(&i, &j)| (Some(i), Some(j))));
        return;
    }
    let mut pairs = Vec::new();
    if ga.len() * gb.len() <= 4_000_000 {
        let (n, m) = (ga.len(), gb.len());
        let mut dp = vec![0f32; (n + 1) * (m + 1)];
        for i in 1..=n {
            for j in 1..=m {
                let s = score(ga[i - 1], gb[j - 1]);
                let diag = if s > 0.05 { dp[(i - 1) * (m + 1) + j - 1] + s } else { 0.0 };
                dp[i * (m + 1) + j] = dp[(i - 1) * (m + 1) + j].max(dp[i * (m + 1) + j - 1]).max(diag);
            }
        }
        let (mut i, mut j) = (n, m);
        while i > 0 && j > 0 {
            let v = dp[i * (m + 1) + j];
            if v == dp[(i - 1) * (m + 1) + j] {
                i -= 1;
            } else if v == dp[i * (m + 1) + j - 1] {
                j -= 1;
            } else {
                pairs.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
            }
        }
        pairs.reverse();
    }
    let (mut pi, mut pj) = (0, 0);
    for (i, j) in pairs.into_iter().chain(std::iter::once((ga.len(), gb.len()))) {
        let (sa, sb) = (&ga[pi..i], &gb[pj..j]);
        if sa.len() == sb.len() {
            out.extend(sa.iter().zip(sb).map(|(&x, &y)| (Some(x), Some(y))));
        } else {
            out.extend(sa.iter().map(|&x| (Some(x), None)));
            out.extend(sb.iter().map(|&y| (None, Some(y))));
        }
        if i < ga.len() {
            out.push((Some(ga[i]), Some(gb[j])));
        }
        pi = i + 1;
        pj = j + 1;
    }
}

/// Uma inserção/exclusão pura que começa com pontuação igual à que vem logo
/// depois é ambígua ("a. b." -> "a. x. b."): desliza o trecho para a pontuação
/// ficar no fim, junto da palavra a que pertence.
fn slide_punct(blocks: &mut Vec<(usize, usize, usize)>, ta: &[Tok], tb: &[Tok]) {
    for i in 1..blocks.len() {
        let (mut prev, mut next) = (blocks[i - 1], blocks[i]);
        let (ea, eb) = (prev.0 + prev.2, prev.1 + prev.2);
        if next.0 == ea && next.1 > eb {
            let mut g = eb;
            while next.2 > 0 && tb[g].punct && tb[g].hash == tb[next.1].hash {
                prev.2 += 1;
                next = (next.0 + 1, next.1 + 1, next.2 - 1);
                g += 1;
            }
        } else if next.1 == eb && next.0 > ea {
            let mut g = ea;
            while next.2 > 0 && ta[g].punct && ta[g].hash == ta[next.0].hash {
                prev.2 += 1;
                next = (next.0 + 1, next.1 + 1, next.2 - 1);
                g += 1;
            }
        }
        blocks[i - 1] = prev;
        blocks[i] = next;
    }
    blocks.retain(|b| b.2 > 0);
}

/// 2·(palavras em comum, na ordem) / (total dos dois lados).
fn seq_similarity(a: &[u64], b: &[u64]) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let m: usize = diff_blocks(a, b).iter().map(|x| x.2).sum();
    2.0 * m as f32 / (a.len() + b.len()) as f32
}

fn sig_similarity(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mad = a.iter().zip(b).map(|(&x, &y)| (x as i32 - y as i32).unsigned_abs()).sum::<u32>() as f32 / a.len() as f32;
    (1.0 - mad / 24.0).max(0.0)
}

// --------------------------------------------------------------------------- visual

struct VisualJob {
    pair: usize,
    pa: usize,
    pb: usize,
    img_a: Image,
    img_b: Image,
    ignore_a: Vec<f32>,
    ignore_b: Vec<f32>,
    objs_a: Vec<(i32, [f32; 4], u64)>,
    objs_b: Vec<(i32, [f32; 4], u64)>,
    /// texto da página mudou de lugar (o resto do layout pode ter acompanhado)
    reflow: bool,
    /// página digitalizada (imagem de página inteira, sem texto)
    scan: bool,
    /// quartos de volta aplicados à imagem de B para alinhar com A
    q: i32,
    /// deslocamento inicial de B em relação a A (px)
    init: [i32; 2],
}

fn overlap_frac(r: [f32; 4], o: [f32; 4]) -> f32 {
    let w = (r[2].min(o[2]) - r[0].max(o[0])).max(0.0);
    let h = (r[3].min(o[3]) - r[1].max(o[1])).max(0.0);
    let area = ((r[2] - r[0]) * (r[3] - r[1])).max(1e-9);
    w * h / area
}

fn mean_color(img: &Image, r: [f32; 4]) -> Option<[u8; 3]> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let px = img.pixels();
    let (x0, x1) = ((r[0] * w as f32) as usize, ((r[2] * w as f32) as usize).min(w));
    let (y0, y1) = ((r[1] * h as f32) as usize, ((r[3] * h as f32) as usize).min(h));
    let (mut s, mut n) = ([0u64; 3], 0u64);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = &px[(y * w + x) * 4..];
            if p[0] > 235 && p[1] > 235 && p[2] > 235 {
                continue;
            }
            for k in 0..3 {
                s[k] += p[k] as u64;
            }
            n += 1;
        }
    }
    (n > 0).then(|| [(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8])
}

fn visual_job(j: VisualJob, o: &FlVisualOpts) -> Vec<Change> {
    let opts = ffi::FlVisualDiffOptions {
        tolerance: o.tolerance,
        radius: o.radius,
        max_shift: o.max_shift,
        cell: o.cell,
        merge_gap: o.merge_gap,
        min_pixels: o.min_pixels,
        ignore_a: j.ignore_a.as_ptr(),
        ignore_a_count: (j.ignore_a.len() / 4) as i32,
        ignore_b: j.ignore_b.as_ptr(),
        ignore_b_count: (j.ignore_b.len() / 4) as i32,
        blur: if j.scan { (o.cell / 6).max(1) } else { 0 },
        init_dx: j.init[0],
        init_dy: j.init[1],
    };
    let opts = if j.scan {
        // digitalização: grão, desfoque e deslocamento de subpixel não são mudanças
        ffi::FlVisualDiffOptions { tolerance: o.tolerance + 32, radius: 2, min_pixels: o.min_pixels * 4, max_shift: o.max_shift * 2, ..opts }
    } else {
        opts
    };
    let mut n = 0i32;
    let mut shift = [0i32; 2];
    let p = unsafe { ffi::fl_image_diff(j.img_a.ptr.as_ptr(), j.img_b.ptr.as_ptr(), &opts, &mut n, shift.as_mut_ptr()) };
    if p.is_null() {
        return Vec::new();
    }
    let regs: Vec<ffi::FlDiffRegion> = unsafe { std::slice::from_raw_parts(p, n.max(0) as usize) }.to_vec();
    unsafe { ffi::fl_free(p as *mut _) };
    let (wa, ha) = (j.img_a.width() as f32, j.img_a.height() as f32);
    let (wb, hb) = (j.img_b.width() as f32, j.img_b.height() as f32);
    let (w, h) = (wa.min(wb), ha.min(hb));
    // imagens trocadas: sem par idêntico, mas de tamanho parecido e perto -> mesma imagem
    let mut b_to_a: HashMap<usize, usize> = HashMap::new();
    {
        let imgs = |v: &[(i32, [f32; 4], u64)]| v.iter().enumerate().filter(|(_, o)| o.0 == 1).map(|(k, o)| (k, o.1, o.2)).collect::<Vec<_>>();
        let (ia, ib) = (imgs(&j.objs_a), imgs(&j.objs_b));
        let mut used = HashSet::new();
        for &(ka, ra, ha) in &ia {
            if ib.iter().any(|x| x.2 == ha) {
                continue;
            }
            let (wa_, ha_) = (ra[2] - ra[0], ra[3] - ra[1]);
            let best = ib
                .iter()
                .filter(|(kb, rb, hb)| {
                    !used.contains(kb)
                        && !ia.iter().any(|x| x.2 == *hb)
                        && ((rb[2] - rb[0]) - wa_).abs() <= 0.15 * wa_.max(0.01)
                        && ((rb[3] - rb[1]) - ha_).abs() <= 0.15 * ha_.max(0.01)
                })
                .map(|(kb, rb, _)| (*kb, (rb[0] - ra[0]).abs() + (rb[1] - ra[1]).abs()))
                .filter(|x| x.1 < 0.25)
                .min_by(|x, y| x.1.total_cmp(&y.1));
            if let Some((kb, _)) = best {
                used.insert(kb);
                b_to_a.insert(kb, ka);
            }
        }
    }
    // (mudança, imagem envolvida, classe)
    let mut items: Vec<(Change, Option<usize>, i32, [f32; 2])> = Vec::new();
    for g in regs {
        let px = [g.x0 * w, g.y0 * h, g.x1 * w, g.y1 * h];
        let ra = [px[0] / wa, px[1] / ha, px[2] / wa, px[3] / ha];
        let rb = [
            (px[0] + shift[0] as f32) / wb,
            (px[1] + shift[1] as f32) / hb,
            (px[2] + shift[0] as f32) / wb,
            (px[3] + shift[1] as f32) / hb,
        ];
        let shifted = g.move_match >= 0.97 && (g.move_dx != 0 || g.move_dy != 0);
        let big = (px[2] - px[0]) * (px[3] - px[1]) >= (o.cell * o.cell * 20) as f32;
        if shifted && (j.scan || !big) {
            continue; // coincidência local (texto repetitivo, grão): não é um deslocamento real
        }
        if std::env::var_os("FILUME_CMP_DEBUG").is_some() {
            eprintln!("p{} shift {:?} cls {} reg {:?} move ({},{}) {:.3} struct {:.2} lum {:.1} chroma {:.1} reflow {}", j.pa + 1, shift, g.cls, px, g.move_dx, g.move_dy, g.move_match, g.structure, g.lum, g.chroma, j.reflow);
        }
        if shifted && j.reflow {
            continue; // só acompanhou o texto que mudou de lugar
        }
        let area = |b: &[f32; 4]| (b[2] - b[0]) * (b[3] - b[1]);
        let img_a = j.objs_a.iter().position(|(k, b, _)| *k == 1 && overlap_frac(ra, *b) >= 0.5);
        let img_b = j.objs_b.iter().position(|(k, b, _)| *k == 1 && overlap_frac(rb, *b) >= 0.5);
        // imagem de página inteira (digitalização, foto de fundo): cada trecho é uma mudança
        let page_img = img_a.map(|k| area(&j.objs_a[k].1) > 0.5).or(img_b.map(|k| area(&j.objs_b[k].1) > 0.5)).unwrap_or(j.scan);
        let img = if page_img { None } else { img_a.or(img_b.map(|k| b_to_a.get(&k).copied().unwrap_or(k + 100_000))) };
        let color_like = g.cls == 1 && g.structure >= 0.8 && (g.chroma >= g.lum * 0.7 || g.lum < 25.0);
        let (kind, detail) = if shifted {
            let what = if img.is_some() { "Imagem deslocada" } else { "Elemento deslocado" };
            (if img.is_some() { Kind::Image } else { Kind::Graphic }, format!("{what} ({} px, {} px)", g.move_dx, g.move_dy))
        } else if page_img {
            if color_like {
                (Kind::Color, "Cor alterada na imagem".to_string())
            } else {
                (Kind::Image, match g.cls {
                    2 if g.ink_b < 0.03 => "Trecho removido da imagem",
                    3 if g.ink_a < 0.03 => "Trecho inserido na imagem",
                    _ => "Trecho da imagem alterado",
                }.to_string())
            }
        } else if img.is_some() {
            if color_like {
                (Kind::Color, "Cores da imagem alteradas".to_string())
            } else {
                (Kind::Image, match g.cls { 2 => "Imagem removida", 3 => "Imagem inserida", _ => "Imagem alterada" }.to_string())
            }
        } else {
            match g.cls {
                2 => (Kind::Graphic, "Elemento gráfico removido".to_string()),
                3 => (Kind::Graphic, "Elemento gráfico inserido".to_string()),
                _ if color_like => (Kind::Color, "Cor alterada".to_string()),
                _ => (Kind::Graphic, "Elemento gráfico alterado".to_string()),
            }
        };
        let c = Change {
            kind,
            page_a: Some(j.pa),
            page_b: Some(j.pb),
            rects_a: vec![ra],
            rects_b: vec![rb],
            text_a: String::new(),
            text_b: String::new(),
            detail,
            pair: j.pair,
        };
        items.push((c, img, g.cls, [g.structure, g.lum]));
    }
    // junta as regiões da mesma imagem e as vizinhas do mesmo tipo
    let near = |x: [f32; 4], y: [f32; 4]| {
        let m = 0.012;
        x[0] - m <= y[2] && y[0] - m <= x[2] && x[1] - m <= y[3] && y[1] - m <= x[3]
    };
    let mut merged: Vec<(Change, Option<usize>, i32, [f32; 2])> = Vec::new();
    for (c, img, cls, st) in items {
        let hit = merged.iter_mut().find(|(m, mi, _, _)| {
            if img.is_some() || mi.is_some() {
                *mi == img && !m.detail.contains("deslocad") && !c.detail.contains("deslocad")
            } else {
                m.kind == c.kind && m.detail == c.detail && near(m.rects_a[0], c.rects_a[0])
            }
        });
        match hit {
            Some((m, _, mcls, mst)) => {
                *mst = [mst[0].min(st[0]), mst[1].max(st[1])];
                m.rects_a[0] = union(m.rects_a[0], c.rects_a[0]);
                m.rects_b[0] = union(m.rects_b[0], c.rects_b[0]);
                if m.kind != c.kind || *mcls != cls {
                    if m.kind == Kind::Color && c.kind == Kind::Color {
                    } else {
                        m.kind = Kind::Image;
                        m.detail = "Imagem alterada".into();
                    }
                    *mcls = 1;
                }
            }
            None => merged.push((c, img, cls, st)),
        }
    }
    // fragmentos minúsculos encostados numa região maior fazem parte dela
    // (ex.: cantos onde uma linha nova cruza uma borda antiga)
    let tiny = |r: [f32; 4]| (r[2] - r[0]) < 0.015 && (r[3] - r[1]) < 0.015;
    let mut k = 0;
    while k < merged.len() {
        let r = merged[k].0.rects_a[0];
        let host = (0..merged.len()).find(|&o| {
            o != k && !tiny(merged[o].0.rects_a[0]) && {
                let q = merged[o].0.rects_a[0];
                r[0] - 0.002 <= q[2] && q[0] - 0.002 <= r[2] && r[1] - 0.002 <= q[3] && q[1] - 0.002 <= r[3]
            }
        });
        match host {
            Some(o) if tiny(r) => {
                let (ra, rb) = (merged[k].0.rects_a[0], merged[k].0.rects_b[0]);
                merged[o].0.rects_a[0] = union(merged[o].0.rects_a[0], ra);
                merged[o].0.rects_b[0] = union(merged[o].0.rects_b[0], rb);
                merged.remove(k);
            }
            _ => k += 1,
        }
    }
    // cores médias, para mostrar de que cor para que cor mudou
    merged
        .into_iter()
        .map(|(mut c, img, _, st)| {
            // mesma forma, diferença pequena de tons: mesma foto com outra compressão
            if c.kind == Kind::Image && img.is_some() && c.detail == "Imagem alterada" && st[0] >= 0.75 && st[1] < 45.0 {
                c.detail = "Mesma imagem com qualidade diferente (recompressão ou reamostragem)".into();
            }
            if c.kind == Kind::Color {
                if let (Some(x), Some(y)) = (mean_color(&j.img_a, c.rects_a[0]), mean_color(&j.img_b, c.rects_b[0])) {
                    c.detail = format!(
                        "{} (#{:02X}{:02X}{:02X} → #{:02X}{:02X}{:02X})",
                        c.detail, x[0], x[1], x[2], y[0], y[1], y[2]
                    );
                }
            }
            if j.q != 0 {
                for r in c.rects_b.iter_mut() {
                    *r = rot_rect((4 - j.q) % 4, *r);
                }
            }
            c
        })
        .collect()
}

#[derive(Clone, Copy)]
struct FlVisualOpts {
    tolerance: i32,
    radius: i32,
    max_shift: i32,
    cell: i32,
    merge_gap: i32,
    min_pixels: i32,
}

/// Ponto normalizado depois de girar a página `q` quartos de volta (horário).
fn rot_pt(q: i32, x: f32, y: f32) -> (f32, f32) {
    match q.rem_euclid(4) {
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        3 => (y, 1.0 - x),
        _ => (x, y),
    }
}

fn rot_rect(q: i32, r: [f32; 4]) -> [f32; 4] {
    let (a, b) = rot_pt(q, r[0], r[1]);
    let (c, d) = rot_pt(q, r[2], r[3]);
    [a.min(c), b.min(d), a.max(c), b.max(d)]
}

fn median2(v: &[[f32; 2]]) -> [f32; 2] {
    let med = |k: usize| {
        let mut x: Vec<f32> = v.iter().map(|d| d[k]).collect();
        x.sort_by(f32::total_cmp);
        x.get(x.len() / 2).copied().unwrap_or(0.0)
    };
    [med(0), med(1)]
}

/// Centros (normalizados) dos tokens correspondentes entre a página A e a B.
fn matched_centers(sa: &Side, sb: &Side, pa: usize, pb: usize, ma: &[usize]) -> Vec<([f32; 2], [f32; 2])> {
    let (s0, s1) = sa.pages[pa];
    let c = |r: &[[f32; 4]]| {
        let u = r.iter().copied().reduce(union)?;
        Some([(u[0] + u[2]) * 0.5, (u[1] + u[3]) * 0.5])
    };
    (s0..s1)
        .filter(|&k| ma[k] != usize::MAX && sb.toks[ma[k]].page as usize == pb)
        .filter_map(|k| Some((c(sa.tok_rects(&sa.toks[k]))?, c(sb.tok_rects(&sb.toks[ma[k]]))?)))
        .collect()
}

/// Página digitalizada: (quase) sem texto e com uma imagem cobrindo a maior parte.
fn is_scan(s: &Side, page: usize, objs: &[(i32, [f32; 4], u64)]) -> bool {
    let (t0, t1) = s.pages[page];
    let img = objs.iter().filter(|(k, _, _)| *k == 1).map(|(_, b, _)| (b[2] - b[0]) * (b[3] - b[1])).fold(0f32, f32::max);
    // com camada de OCR (texto invisível) a imagem ainda cobre a página toda
    img > 0.7 || (t1 - t0 < 3 && img > 0.5)
}

fn tok_same_place(sa: &Side, t: &Tok, sb: &Side, u: &Tok) -> bool {
    let (r, q) = (sa.tok_rects(t), sb.tok_rects(u));
    r.len() == q.len() && r.iter().zip(q).all(|(x, y)| (x[0] - y[0]).abs() < 0.00015 && (x[1] - y[1]).abs() < 0.00015)
}

/// Todo o texto da página A tem par na página B, no mesmo lugar, sem mudança de
/// formatação, e B não tem texto a mais.
fn text_identical(sa: &Side, sb: &Side, pa: usize, pb: usize, ma: &[usize], expl: &HashSet<usize>) -> bool {
    let (s0, s1) = sa.pages[pa];
    let (t0, t1) = sb.pages[pb];
    s1 - s0 == t1 - t0
        && (s0..s1).all(|k| {
            let m = ma[k];
            m != usize::MAX && !expl.contains(&k) && sb.toks[m].page as usize == pb && tok_same_place(sa, &sa.toks[k], sb, &sb.toks[m])
        })
}

/// Todo token da página tem par e nenhum faz parte de uma mudança.
fn text_all_matched(s: &Side, page: usize, m: &[usize], expl: &HashSet<usize>) -> bool {
    let (s0, s1) = s.pages[page];
    (s0..s1).all(|k| m[k] != usize::MAX && !expl.contains(&k))
}

/// Mesmos objetos (pela assinatura); os grandes (fundos) também na mesma posição.
fn objects_same_content(a: &[(i32, [f32; 4], u64)], b: &[(i32, [f32; 4], u64)]) -> bool {
    if a.len() != b.len() || a.iter().chain(b).any(|o| o.0 < 0) {
        return false;
    }
    let key = |o: &(i32, [f32; 4], u64)| {
        let big = (o.1[2] - o.1[0]) * (o.1[3] - o.1[1]) >= 0.25;
        let k = obj_key(o);
        (k.0, k.1, if big { k.2 } else { 0 }, if big { k.3 } else { 0 })
    };
    let mut x: Vec<_> = a.iter().map(key).collect();
    let mut y: Vec<_> = b.iter().map(key).collect();
    x.sort_unstable();
    y.sort_unstable();
    x == y
}

fn obj_key(o: &(i32, [f32; 4], u64)) -> (i32, u64, i32, i32) {
    (o.0, o.2, (o.1[0] * 2000.0).round() as i32, (o.1[1] * 2000.0).round() as i32)
}

/// Mesmos objetos (assinatura e posição) nas duas páginas?
fn objects_equal(a: &[(i32, [f32; 4], u64)], b: &[(i32, [f32; 4], u64)]) -> bool {
    if a.len() != b.len() || a.iter().chain(b).any(|o| o.0 < 0) {
        return false;
    }
    let mut x: Vec<_> = a.iter().map(obj_key).collect();
    let mut y: Vec<_> = b.iter().map(obj_key).collect();
    x.sort_unstable();
    y.sort_unstable();
    x == y
}

/// Objetos iguais que mudaram de lugar, agrupados pelo deslocamento:
/// (deslocamento normalizado, caixa em A, caixa em B, é imagem).
fn moved_objects(a: &[(i32, [f32; 4], u64)], b: &[(i32, [f32; 4], u64)]) -> Vec<([f32; 2], [f32; 4], [f32; 4], bool)> {
    let mut left_b: HashMap<(i32, i32, i32, u64), u32> = HashMap::new();
    let mut by_hash_b: HashMap<u64, Vec<usize>> = HashMap::new();
    for (k, o) in b.iter().enumerate() {
        let key = obj_key(o);
        *left_b.entry((key.0, key.2, key.3, key.1)).or_default() += 1;
        by_hash_b.entry(o.2).or_default().push(k);
    }
    let mut un_a = Vec::new();
    for o in a {
        let key = obj_key(o);
        match left_b.get_mut(&(key.0, key.2, key.3, key.1)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => un_a.push(o),
        }
    }
    let still_b = |o: &(i32, [f32; 4], u64), used: &HashSet<usize>, k: usize| {
        let key = obj_key(o);
        !used.contains(&k) && left_b.get(&(key.0, key.2, key.3, key.1)).copied().unwrap_or(0) > 0
    };
    let mut used = HashSet::new();
    let mut groups: Vec<([f32; 2], [f32; 4], [f32; 4], bool)> = Vec::new();
    for o in un_a {
        let Some(cands) = by_hash_b.get(&o.2) else { continue };
        let hit = cands.iter().copied().filter(|&k| still_b(&b[k], &used, k)).min_by(|&x, &y| {
            let d = |q: &[f32; 4]| (q[0] - o.1[0]).abs() + (q[1] - o.1[1]).abs();
            d(&b[x].1).total_cmp(&d(&b[y].1))
        });
        let Some(k) = hit else { continue };
        used.insert(k);
        let q = b[k].1;
        let area = (o.1[2] - o.1[0]) * (o.1[3] - o.1[1]);
        if area > 0.25 {
            continue; // fundo de página: não ignorar uma área tão grande
        }
        let d = [q[0] - o.1[0], q[1] - o.1[1]];
        let is_img = o.0 == 1;
        match groups.iter_mut().find(|g| (g.0[0] - d[0]).abs() < 0.002 && (g.0[1] - d[1]).abs() < 0.002 && g.3 == is_img) {
            Some(g) => {
                g.1 = union(g.1, o.1);
                g.2 = union(g.2, q);
            }
            None => groups.push((d, o.1, q, is_img)),
        }
    }
    groups
}

/// Algum texto correspondente da página mudou de posição?
fn reflowed(sa: &Side, sb: &Side, pa: usize, pb: usize, ma: &[usize]) -> bool {
    let (s0, s1) = sa.pages[pa];
    (s0..s1).any(|k| {
        let m = ma[k];
        m != usize::MAX && {
            let (t, u) = (&sa.toks[k], &sb.toks[m]);
            u.page as usize != pb || {
                let (r, q) = (sa.tok_rects(t), sb.tok_rects(u));
                !r.is_empty() && !q.is_empty() && ((r[0][0] - q[0][0]).abs() > 0.003 || (r[0][1] - q[0][1]).abs() > 0.003)
            }
        }
    })
}

// --------------------------------------------------------------------------- execução

fn open(i: &Input, which: &str) -> Result<PdfDoc> {
    PdfDoc::open(i.path, i.password).map_err(|e| {
        if e.needs_password {
            format!("O documento {which} está protegido: informe a senha.")
        } else {
            format!("Não foi possível abrir o documento {which}: {}", e.message)
        }
    })
}

fn fingerprints(i: &Input, n: usize, salt: u64) -> Vec<u64> {
    let mut v = vec![0u64; n];
    let Ok(c) = path_c(i.path) else { return (0..n as u64).map(|k| k ^ salt).collect() };
    let pw = i.password.map(to_c);
    let r = unsafe { ffi::fl_pdf_page_fingerprints(c.as_ptr(), pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()), v.as_mut_ptr(), n as i32) };
    if r as usize != n {
        // sem impressões digitais confiáveis: valores únicos (nunca iguais entre os lados)
        return (0..n as u64).map(|k| (k + 1).wrapping_mul(0x9e3779b97f4a7c15) ^ salt).collect();
    }
    v
}

pub fn run(a: Input, b: Input, o: &Options, progress: &mut dyn FnMut(f32, &str) -> bool) -> Result<Report> {
    let t0 = Instant::now();
    macro_rules! step {
        ($f:expr, $m:expr) => {
            if !progress($f as f32, $m) {
                return Err(CANCELLED.into());
            }
        };
    }
    let da = open(&a, "antigo")?;
    let db = open(&b, "novo")?;
    let (na, nb) = (da.page_count(), db.page_count());
    step!(0.0, "Analisando a estrutura das páginas");
    let fa = fingerprints(&a, na, 0xa);
    let fb = fingerprints(&b, nb, 0xb);
    let mut fp_b: HashMap<u64, Vec<usize>> = HashMap::new();
    for (j, &f) in fb.iter().enumerate() {
        fp_b.entry(f).or_default().push(j);
    }

    // 1. texto
    let (mut sa, mut sb) = (Side::default(), Side::default());
    let total = (na + nb).max(1) as f32;
    for i in 0..na {
        extract_page(&da, i, &mut sa, o.ignore_case);
        if i % 4 == 0 {
            step!(0.02 + 0.30 * i as f32 / total, "Lendo o texto do documento antigo");
        }
    }
    for j in 0..nb {
        extract_page(&db, j, &mut sb, o.ignore_case);
        if j % 4 == 0 {
            step!(0.02 + 0.30 * (na + j) as f32 / total, "Lendo o texto do documento novo");
        }
    }
    step!(0.33, "Comparando o texto");
    let ha: Vec<u64> = sa.toks.iter().map(|t| t.hash).collect();
    let hb: Vec<u64> = sb.toks.iter().map(|t| t.hash).collect();
    let td = Instant::now();
    let mut blocks = diff_blocks(&ha, &hb);
    if std::env::var_os("FILUME_CMP_DEBUG").is_some() {
        eprintln!("diff {} x {} -> {} blocos em {:.2}s", ha.len(), hb.len(), blocks.len(), td.elapsed().as_secs_f64());
    }
    slide_punct(&mut blocks, &sa.toks, &sb.toks);

    // 2. alinhamento das páginas
    let mut counts: HashMap<(usize, usize), u32> = HashMap::new();
    for &(ia, ib, len) in &blocks {
        for k in 0..len {
            *counts.entry((sa.toks[ia + k].page as usize, sb.toks[ib + k].page as usize)).or_default() += 1;
        }
    }
    let ca: Vec<usize> = sa.pages.iter().map(|p| p.1 - p.0).collect();
    let cb: Vec<usize> = sb.pages.iter().map(|p| p.1 - p.0).collect();
    // assinaturas visuais só das páginas (quase) sem texto
    step!(0.36, "Alinhando as páginas");
    let textless = |c: usize| c < 3;
    let mut sig_a: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut sig_b: HashMap<usize, Vec<u8>> = HashMap::new();
    for i in (0..na).filter(|&i| textless(ca[i])) {
        if let Ok(im) = da.render(i, 96, 96) {
            sig_a.insert(i, im.signature(16));
        }
    }
    for j in (0..nb).filter(|&j| textless(cb[j])) {
        if let Ok(im) = db.render(j, 96, 96) {
            sig_b.insert(j, im.signature(16));
        }
    }
    let score = |i: usize, j: usize| -> f32 {
        if fa[i] == fb[j] {
            return 1.0;
        }
        if let (Some(x), Some(y)) = (sig_a.get(&i), sig_b.get(&j)) {
            return sig_similarity(x, y);
        }
        let m = counts.get(&(i, j)).copied().unwrap_or(0) as f32;
        if ca[i] + cb[j] == 0 {
            0.0
        } else {
            2.0 * m / (ca[i] + cb[j]) as f32
        }
    };
    let mut cand: Vec<(usize, usize, f32)> = Vec::new();
    for (&(i, j), _) in &counts {
        let s = score(i, j);
        if s >= 0.2 {
            cand.push((i, j, s));
        }
    }
    let mut seen: HashSet<(usize, usize)> = cand.iter().map(|c| (c.0, c.1)).collect();
    let ratio = nb as f32 / na.max(1) as f32;
    for (i, f) in fa.iter().enumerate() {
        if let Some(js) = fp_b.get(f) {
            let exp = i as f32 * ratio;
            let mut js = js.clone();
            js.sort_by(|&x, &y| (x as f32 - exp).abs().total_cmp(&(y as f32 - exp).abs()));
            for &j in js.iter().take(6) {
                if seen.insert((i, j)) {
                    cand.push((i, j, 1.0));
                }
            }
        }
    }
    for (&i, x) in &sig_a {
        let exp = i as f32 * ratio;
        for (&j, y) in &sig_b {
            if (j as f32 - exp).abs() > 60.0 || seen.contains(&(i, j)) {
                continue;
            }
            let s = sig_similarity(x, y);
            if s >= 0.5 {
                seen.insert((i, j));
                cand.push((i, j, s));
            }
        }
    }
    let anchors = chain(cand, nb);
    let mut rows: Vec<(Option<usize>, Option<usize>)> = Vec::new();
    {
        let (mut pi, mut pj) = (0usize, 0usize);
        for &(i, j) in anchors.iter().chain(std::iter::once(&(na, nb))) {
            let ga: Vec<usize> = (pi..i).collect();
            let gb: Vec<usize> = (pj..j).collect();
            fill_gap(&ga, &gb, &score, &mut rows);
            if i < na {
                rows.push((Some(i), Some(j)));
            }
            pi = i + 1;
            pj = j + 1;
        }
    }
    // páginas movidas: sem par, mas com conteúdo quase igual a outra sem par
    let un_a: Vec<usize> = rows.iter().filter_map(|r| if r.1.is_none() { r.0 } else { None }).collect();
    let un_b: Vec<usize> = rows.iter().filter_map(|r| if r.0.is_none() { r.1 } else { None }).collect();
    let mut moved: HashMap<usize, usize> = HashMap::new(); // B -> A
    if !un_a.is_empty() && !un_b.is_empty() && un_a.len() * un_b.len() <= 250_000 {
        let bag = |s: &Side, p: usize| -> HashMap<u64, u32> {
            let mut m = HashMap::new();
            for t in &s.toks[s.pages[p].0..s.pages[p].1] {
                *m.entry(t.hash).or_default() += 1;
            }
            m
        };
        let bags_b: Vec<HashMap<u64, u32>> = un_b.iter().map(|&j| bag(&sb, j)).collect();
        let mut used = HashSet::new();
        for &i in &un_a {
            let ba = bag(&sa, i);
            let mut best = (0.0f32, usize::MAX);
            for (k, &j) in un_b.iter().enumerate() {
                if used.contains(&j) {
                    continue;
                }
                let s = if fa[i] == fb[j] {
                    1.0
                } else if let (Some(x), Some(y)) = (sig_a.get(&i), sig_b.get(&j)) {
                    sig_similarity(x, y) * 0.95
                } else if ca[i] + cb[j] > 0 {
                    let common: u32 = ba.iter().map(|(h, &n)| n.min(bags_b[k].get(h).copied().unwrap_or(0))).sum();
                    let bag_dice = 2.0 * common as f32 / (ca[i] + cb[j]) as f32;
                    // palavras parecidas não bastam: confirma pela ordem
                    if bag_dice < 0.6 || bag_dice <= best.0 {
                        bag_dice.min(0.59)
                    } else {
                        seq_similarity(&ha[sa.pages[i].0..sa.pages[i].1], &hb[sb.pages[j].0..sb.pages[j].1])
                    }
                } else {
                    0.0
                };
                if s > best.0 {
                    best = (s, j);
                }
            }
            if best.0 >= 0.6 {
                used.insert(best.1);
                moved.insert(best.1, i);
            }
        }
    }
    let moved_a: HashSet<usize> = moved.values().copied().collect();
    let mut pairs: Vec<PagePair> = Vec::new();
    for (ra, rb) in rows {
        match (ra, rb) {
            (Some(i), None) if moved_a.contains(&i) => continue,
            (None, Some(j)) if moved.contains_key(&j) => {
                let i = moved[&j];
                pairs.push(PagePair { a: Some(i), b: Some(j), moved: true, same_fingerprint: fa[i] == fb[j], changes: 0 })
            }
            _ => pairs.push(PagePair {
                a: ra,
                b: rb,
                moved: false,
                same_fingerprint: matches!((ra, rb), (Some(i), Some(j)) if fa[i] == fb[j]),
                changes: 0,
            }),
        }
    }
    let mut pair_of_a = vec![usize::MAX; na];
    let mut pair_of_b = vec![usize::MAX; nb];
    for (k, p) in pairs.iter().enumerate() {
        if let Some(i) = p.a {
            pair_of_a[i] = k;
        }
        if let Some(j) = p.b {
            pair_of_b[j] = k;
        }
    }

    // 3. pares de tokens correspondentes e trechos editados
    let mut ma = vec![usize::MAX; sa.toks.len()];
    let mut mb = vec![usize::MAX; sb.toks.len()];
    let mut edits: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> = Vec::new();
    let on_moved_a = |k: usize| moved_a.contains(&(sa.toks[k].page as usize));
    let on_moved_b = |k: usize| moved.contains_key(&(sb.toks[k].page as usize));
    let collect = |blocks: &[(usize, usize, usize)], ra: std::ops::Range<usize>, rb: std::ops::Range<usize>, filter: bool, ma: &mut Vec<usize>, mb: &mut Vec<usize>, edits: &mut Vec<(std::ops::Range<usize>, std::ops::Range<usize>)>| {
        let (mut pa, mut pb) = (ra.start, rb.start);
        for &(ia, ib, len) in blocks.iter().chain(std::iter::once(&(ra.end, rb.end, 0))) {
            if ia > pa || ib > pb {
                edits.push((pa..ia, pb..ib));
            }
            for k in 0..len {
                if filter && (on_moved_a(ia + k) || on_moved_b(ib + k)) {
                    continue;
                }
                ma[ia + k] = ib + k;
                mb[ib + k] = ia + k;
            }
            pa = ia + len;
            pb = ib + len;
        }
    };
    collect(&blocks, 0..sa.toks.len(), 0..sb.toks.len(), true, &mut ma, &mut mb, &mut edits);
    // as edições globais não devem incluir as páginas movidas (tratadas à parte)
    let mut global_edits: Vec<_> = std::mem::take(&mut edits).into_iter().map(|(x, y)| (x, y, None::<()>)).collect();
    for (&j, &i) in &moved {
        let (ra, rb) = (sa.pages[i].0..sa.pages[i].1, sb.pages[j].0..sb.pages[j].1);
        let local = diff_blocks(&ha[ra.clone()], &hb[rb.clone()]);
        let local: Vec<_> = local.into_iter().map(|(x, y, l)| (x + ra.start, y + rb.start, l)).collect();
        collect(&local, ra, rb, false, &mut ma, &mut mb, &mut edits);
    }
    global_edits.extend(edits.into_iter().map(|(x, y)| (x, y, Some(()))));

    let mut changes: Vec<Change> = Vec::new();
    let mut text_ign_a: HashSet<usize> = HashSet::new(); // tokens já explicados (não comparar pixels)
    let mut text_ign_b: HashSet<usize> = HashSet::new();
    if o.text {
        let mut ins: Vec<(Change, std::ops::Range<usize>)> = Vec::new();
        let mut del: Vec<(Change, std::ops::Range<usize>)> = Vec::new();
        for (ra, rb, local) in global_edits {
            // separa por página (descartando tokens de páginas movidas, que têm diff próprio)
            let split = |s: &Side, r: std::ops::Range<usize>, skip: &dyn Fn(usize) -> bool, m: &[usize]| {
                let mut segs: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
                for k in r {
                    if skip(k) || m[k] != usize::MAX {
                        continue;
                    }
                    let p = s.toks[k].page as usize;
                    match segs.last_mut() {
                        Some((lp, lr)) if *lp == p && lr.end == k => lr.end = k + 1,
                        _ => segs.push((p, k..k + 1)),
                    }
                }
                segs
            };
            let segs_a = split(&sa, ra.clone(), &|k| local.is_none() && on_moved_a(k), &ma);
            let segs_b = split(&sb, rb.clone(), &|k| local.is_none() && on_moved_b(k), &mb);
            let n = segs_a.len().max(segs_b.len());
            for k in 0..n {
                let sa_k = segs_a.get(k);
                let sb_k = segs_b.get(k);
                let rects = |s: &Side, r: &std::ops::Range<usize>| -> Vec<[f32; 4]> {
                    let mut v: Vec<[f32; 4]> = Vec::new();
                    for t in &s.toks[r.clone()] {
                        for &q in s.tok_rects(t) {
                            match v.last_mut() {
                                Some(l) if (l[1] - q[1]).abs() < 0.004 && (l[3] - q[3]).abs() < 0.004 && q[0] - l[2] < 0.03 => *l = union(*l, q),
                                _ => v.push(q),
                            }
                        }
                    }
                    v
                };
                let mut c = Change {
                    kind: Kind::Replaced,
                    page_a: sa_k.map(|x| x.0),
                    page_b: sb_k.map(|x| x.0),
                    rects_a: sa_k.map(|x| rects(&sa, &x.1)).unwrap_or_default(),
                    rects_b: sb_k.map(|x| rects(&sb, &x.1)).unwrap_or_default(),
                    text_a: sa_k.map(|x| sa.join(x.1.clone())).unwrap_or_default(),
                    text_b: sb_k.map(|x| sb.join(x.1.clone())).unwrap_or_default(),
                    detail: String::new(),
                    pair: 0,
                };
                if let Some((_, r)) = sa_k {
                    text_ign_a.extend(r.clone());
                }
                if let Some((_, r)) = sb_k {
                    text_ign_b.extend(r.clone());
                }
                match (sa_k, sb_k) {
                    (Some((_, r)), None) => {
                        c.kind = Kind::Deleted;
                        del.push((c, r.clone()));
                    }
                    (None, Some((_, r))) => {
                        c.kind = Kind::Inserted;
                        ins.push((c, r.clone()));
                    }
                    _ => changes.push(c),
                }
            }
        }
        // trecho excluído num lugar e inserido (quase) igual em outro = movido
        let shingles = |s: &Side, r: &std::ops::Range<usize>| -> Vec<u64> {
            s.toks[r.clone()].windows(3).map(|w| w[0].hash.rotate_left(1) ^ w[1].hash.rotate_left(7) ^ w[2].hash.rotate_left(13)).collect()
        };
        let mut index: HashMap<u64, Vec<usize>> = HashMap::new();
        for (k, (_, r)) in ins.iter().enumerate() {
            if r.len() >= 5 {
                for h in shingles(&sb, r) {
                    let v = index.entry(h).or_default();
                    if v.last() != Some(&k) && v.len() < 32 {
                        v.push(k);
                    }
                }
            }
        }
        let mut taken = vec![false; ins.len()];
        for (mut c, r) in del {
            let mut hit = None;
            if r.len() >= 5 {
                let mut votes: HashMap<usize, u32> = HashMap::new();
                for h in shingles(&sa, &r) {
                    for &k in index.get(&h).map(|v| v.as_slice()).unwrap_or(&[]) {
                        *votes.entry(k).or_default() += 1;
                    }
                }
                let mut cands: Vec<(usize, u32)> = votes.into_iter().filter(|&(k, _)| !taken[k]).collect();
                cands.sort_by(|x, y| y.1.cmp(&x.1));
                for (k, _) in cands.into_iter().take(4) {
                    let sim = seq_similarity(&ha[r.clone()], &hb[ins[k].1.clone()]);
                    if sim >= 0.8 {
                        hit = Some((k, sim));
                        break;
                    }
                }
            }
            if let Some((k, sim)) = hit {
                taken[k] = true;
                let other = &ins[k].0;
                c.kind = Kind::Moved;
                c.page_b = other.page_b;
                c.rects_b = other.rects_b.clone();
                c.text_b = other.text_b.clone();
                c.detail = if c.page_a == c.page_b {
                    format!("Trecho movido de lugar na página {}", c.page_b.unwrap_or(0) + 1)
                } else {
                    format!("Movido da página {} para a página {}", c.page_a.unwrap_or(0) + 1, c.page_b.unwrap_or(0) + 1)
                };
                if sim < 0.999 {
                    c.detail.push_str(" (com alterações)");
                }
            }
            changes.push(c);
        }
        for (k, (c, _)) in ins.into_iter().enumerate() {
            if !taken[k] {
                changes.push(c);
            }
        }
    }

    // 4. formatação dos tokens correspondentes
    if o.format {
        let fia: Vec<FontInfo> = sa.fonts.iter().map(|f| font_info(f)).collect();
        let fib: Vec<FontInfo> = sb.fonts.iter().map(|f| font_info(f)).collect();
        let mut cur: Option<(Change, usize)> = None; // mudança em andamento e último índice em A
        let flush = |cur: &mut Option<(Change, usize)>, changes: &mut Vec<Change>| {
            if let Some((c, _)) = cur.take() {
                changes.push(c);
            }
        };
        for i in 0..sa.toks.len() {
            let j = ma[i];
            if j == usize::MAX {
                continue;
            }
            let (ta, tb) = (&sa.toks[i], &sb.toks[j]);
            let d = format_delta(&sa, ta, &fia, &sb, tb, &fib);
            if d.is_empty() {
                continue;
            }
            text_ign_a.insert(i);
            text_ign_b.insert(j);
            let cont = matches!(&cur, Some((c, last)) if c.detail == d && *last + 3 >= i
                && c.page_a == Some(ta.page as usize) && c.page_b == Some(tb.page as usize));
            if !cont {
                flush(&mut cur, &mut changes);
                cur = Some((
                    Change {
                        kind: Kind::Format,
                        page_a: Some(ta.page as usize),
                        page_b: Some(tb.page as usize),
                        rects_a: Vec::new(),
                        rects_b: Vec::new(),
                        text_a: String::new(),
                        text_b: String::new(),
                        detail: d,
                        pair: 0,
                    },
                    i,
                ));
            }
            let (c, last) = cur.as_mut().unwrap();
            *last = i;
            let add = |v: &mut Vec<[f32; 4]>, rs: &[[f32; 4]]| {
                for &q in rs {
                    match v.last_mut() {
                        Some(l) if (l[1] - q[1]).abs() < 0.006 && q[0] - l[2] < 0.03 => *l = union(*l, q),
                        _ => v.push(q),
                    }
                }
            };
            add(&mut c.rects_a, sa.tok_rects(ta));
            add(&mut c.rects_b, sb.tok_rects(tb));
            if !c.text_a.is_empty() && !ta.punct {
                c.text_a.push(' ');
            }
            if c.text_a.len() < 300 {
                c.text_a.push_str(sa.tok_text(ta));
            }
            c.text_b = c.text_a.clone();
        }
        flush(&mut cur, &mut changes);
    }

    // 5. páginas
    let mut stats = Stats { words_a: sa.toks.len(), words_b: sb.toks.len(), ..Default::default() };
    let mm = |pt: f64| (pt * 25.4 / 72.0).round();
    for (k, p) in pairs.iter().enumerate() {
        let mk = |kind: Kind, detail: String| Change {
            kind,
            page_a: p.a,
            page_b: p.b,
            rects_a: Vec::new(),
            rects_b: Vec::new(),
            text_a: String::new(),
            text_b: String::new(),
            detail,
            pair: k,
        };
        match (p.a, p.b) {
            (Some(i), None) => {
                let (t0, t1) = sa.pages[i];
                let moved_text = t1 > t0 && (t0..t1).all(|k| ma[k] != usize::MAX);
                changes.push(mk(
                    Kind::PageDeleted,
                    if moved_text {
                        format!("Página {} do antigo: o texto dela continua no novo, em outras páginas", i + 1)
                    } else {
                        format!("Página {} do antigo não existe no novo", i + 1)
                    },
                ))
            }
            (None, Some(j)) => {
                let (t0, t1) = sb.pages[j];
                let moved_text = t1 > t0 && (t0..t1).all(|k| mb[k] != usize::MAX);
                changes.push(mk(
                    Kind::PageInserted,
                    if moved_text {
                        format!("Página {} do novo: só texto que já existia, empurrado pelo refluxo", j + 1)
                    } else {
                        format!("Página {} do novo não existe no antigo", j + 1)
                    },
                ))
            }
            (Some(i), Some(j)) => {
                if p.moved {
                    changes.push(mk(Kind::PageMoved, format!("Página {} do antigo agora é a página {}", i + 1, j + 1)));
                }
                if let (Some(x), Some(y)) = (da.page_size(i), db.page_size(j)) {
                    if (x.0 - y.0).abs() > 1.5 || (x.1 - y.1).abs() > 1.5 {
                        let orient = (x.0 > x.1) != (y.0 > y.1);
                        changes.push(mk(
                            Kind::PageSize,
                            format!(
                                "{} × {} mm → {} × {} mm{}",
                                mm(x.0),
                                mm(x.1),
                                mm(y.0),
                                mm(y.1),
                                if orient { " (orientação alterada)" } else { "" }
                            ),
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    // 6. diferença visual
    if o.visual {
        let dpi = o.quality.dpi();
        let scale = (dpi / 100.0) as f32;
        let vo = FlVisualOpts {
            tolerance: match o.sensitivity {
                Sensitivity::High => 24,
                Sensitivity::Normal => 40,
                Sensitivity::Low => 64,
            },
            radius: if dpi >= 140.0 { 2 } else { 1 },
            max_shift: (dpi * 0.12) as i32,
            cell: (6.0 * scale).round().max(4.0) as i32,
            merge_gap: 0,
            min_pixels: (match o.sensitivity {
                Sensitivity::High => 3.0,
                Sensitivity::Normal => 8.0,
                Sensitivity::Low => 20.0,
            } * scale
                * scale)
                .round()
                .max(2.0) as i32,
        };
        let todo: Vec<usize> = (0..pairs.len()).filter(|&k| pairs[k].a.is_some() && pairs[k].b.is_some() && !pairs[k].same_fingerprint).collect();
        stats.identical_pages = pairs.iter().filter(|p| p.same_fingerprint).count();
        let mut rendered = 0usize;
        let mut equivalent = 0usize;
        let mut reflowed_only = 0usize;
        let mut moved_changes: Vec<Change> = Vec::new();
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
        let (tx, rx) = mpsc::sync_channel::<VisualJob>(workers + 1);
        let rx = Arc::new(Mutex::new(rx));
        let (rtx, rrx) = mpsc::channel::<Vec<Change>>();
        // retângulos de texto a ignorar em uma página: tudo que não for um token
        // igual, no mesmo lugar, no par correspondente
        let ignore = |s: &Side, other: &Side, page: usize, opage: usize, m: &[usize], expl: &HashSet<usize>| -> Vec<f32> {
            let mut v = Vec::new();
            let (s0, s1) = s.pages[page];
            for k in s0..s1 {
                let t = &s.toks[k];
                let keep = !expl.contains(&k) || !o.text && !o.format;
                let same_place = m[k] != usize::MAX && {
                    let u = &other.toks[m[k]];
                    u.page as usize == opage && {
                        let (r, q) = (s.tok_rects(t), other.tok_rects(u));
                        r.len() == q.len()
                            && r.iter().zip(q).all(|(x, y)| (x[0] - y[0]).abs() < 0.00015 && (x[1] - y[1]).abs() < 0.00015)
                    }
                };
                // texto igual, no mesmo lugar, com a mesma formatação já foi conferido
                // pela comparação de texto: diferenças de pixel ali são só suavização.
                // Sem a checagem de formatação, deixa os pixels decidirem.
                if same_place && keep && !o.format {
                    continue;
                }
                if m[k] == usize::MAX && !expl.contains(&k) {
                    continue; // não explicado pelo texto: deixa a comparação visual achar
                }
                for r in s.tok_rects(t) {
                    v.extend_from_slice(r);
                }
            }
            v
        };
        let res: Result<()> = std::thread::scope(|sc| {
            for _ in 0..workers {
                let rx = Arc::clone(&rx);
                let rtx = rtx.clone();
                sc.spawn(move || loop {
                    let job = { rx.lock().unwrap().recv() };
                    let Ok(job) = job else { break };
                    if rtx.send(visual_job(job, &vo)).is_err() {
                        break;
                    }
                });
            }
            drop(rtx);
            let n = todo.len().max(1) as f32;
            for (done, &k) in todo.iter().enumerate() {
                let (i, j) = (pairs[k].a.unwrap(), pairs[k].b.unwrap());
                if !progress(0.40 + 0.58 * done as f32 / n, &format!("Comparando visualmente: página {} de {}", done + 1, todo.len())) {
                    drop(tx);
                    return Err(CANCELLED.to_string());
                }
                let px = |s: Option<(f64, f64)>| {
                    let (w, h) = s.unwrap_or((612.0, 792.0));
                    (((w * dpi / 72.0).round() as u32).clamp(16, 5000), ((h * dpi / 72.0).round() as u32).clamp(16, 5000))
                };
                let (sza, szb) = (da.page_size(i), db.page_size(j));
                let objs_a = da.page_objects(i);
                let objs_b = db.page_objects(j);
                let reflow = reflowed(&sa, &sb, i, j, &ma);
                // texto idêntico no mesmo lugar + mesmos objetos = mesma aparência
                let same_size = matches!((sza, szb), (Some(x), Some(y)) if (x.0 - y.0).abs() < 0.01 && (x.1 - y.1).abs() < 0.01);
                if same_size && !reflow && text_identical(&sa, &sb, i, j, &ma, &text_ign_a) && objects_equal(&objs_a, &objs_b) {
                    equivalent += 1;
                    continue;
                }
                // só refluxo: todo o texto tem par sem mudança e os objetos são os mesmos
                // (no máximo deslocados). Os pixels não teriam nada a acrescentar; no
                // modo Alta a página é conferida mesmo assim.
                if o.quality != Quality::High
                    && same_size
                    && text_all_matched(&sa, i, &ma, &text_ign_a)
                    && text_all_matched(&sb, j, &mb, &text_ign_b)
                    && objects_same_content(&objs_a, &objs_b)
                {
                    reflowed_only += 1;
                    continue;
                }
                // objetos que só mudaram de lugar: não comparar pixel a pixel
                let (mut extra_a, mut extra_b) = (Vec::new(), Vec::new());
                let moved_objs = if same_size { moved_objects(&objs_a, &objs_b) } else { Vec::new() };
                for (dxy, ra, rb, is_img) in moved_objs {
                    extra_a.extend_from_slice(&ra);
                    extra_b.extend_from_slice(&rb);
                    if !reflow {
                        let (w, h) = sza.unwrap_or((612.0, 792.0));
                        moved_changes.push(Change {
                            kind: if is_img { Kind::Image } else { Kind::Graphic },
                            page_a: Some(i),
                            page_b: Some(j),
                            rects_a: vec![ra],
                            rects_b: vec![rb],
                            text_a: String::new(),
                            text_b: String::new(),
                            detail: format!(
                                "{} ({:.0} mm na horizontal, {:.0} mm na vertical)",
                                if is_img { "Imagem deslocada" } else { "Elemento deslocado" },
                                dxy[0] as f64 * w * 25.4 / 72.0,
                                dxy[1] as f64 * h * 25.4 / 72.0
                            ),
                            pair: k,
                        });
                    }
                }
                let (wa, ha) = px(sza);
                let (wb, hb) = px(szb);
                let (Ok(img_a), Ok(mut img_b)) = (da.render_exact(i, wa, ha), db.render_exact(j, wb, hb)) else { continue };
                rendered += 1;
                let mut ignore_a = ignore(&sa, &sb, i, j, &ma, &text_ign_a);
                let mut ignore_b = ignore(&sb, &sa, j, i, &mb, &text_ign_b);
                ignore_a.extend(extra_a);
                ignore_b.extend(extra_b);
                // página girada ou de outro tamanho: alinha o conteúdo antes dos pixels
                let mut q = 0;
                let mut init = [0i32; 2];
                let mut objs_b = objs_b;
                if !same_size {
                    let pts = matched_centers(&sa, &sb, i, j, &ma);
                    let landscape = |w: u32, h: u32| w > h;
                    let cands: &[i32] = if landscape(wa, ha) != landscape(wb, hb) { &[1, 3] } else { &[0, 2] };
                    let dims_b = |q: i32| if q % 2 == 1 { (hb as f32, wb as f32) } else { (wb as f32, hb as f32) };
                    let offsets = |q: i32| -> Vec<[f32; 2]> {
                        let (bw, bh) = dims_b(q);
                        pts.iter()
                            .map(|(a, b)| {
                                let (x, y) = rot_pt(q, b[0], b[1]);
                                [x * bw - a[0] * wa as f32, y * bh - a[1] * ha as f32]
                            })
                            .collect()
                    };
                    if pts.len() >= 3 {
                        let spread = |q: i32| {
                            let v = offsets(q);
                            let m = median2(&v);
                            v.iter().map(|d| (d[0] - m[0]).abs() + (d[1] - m[1]).abs()).sum::<f32>() / v.len() as f32
                        };
                        q = *cands.iter().min_by(|&&x, &&y| spread(x).total_cmp(&spread(y))).unwrap();
                        let m = median2(&offsets(q));
                        init = [m[0].round() as i32, m[1].round() as i32];
                    } else {
                        let sig = img_a.signature(24);
                        q = *cands
                            .iter()
                            .max_by(|&&x, &&y| {
                                let s = |q: i32| img_b.rotate(q).map(|im| sig_similarity(&sig, &im.signature(24))).unwrap_or(0.0);
                                s(x).total_cmp(&s(y))
                            })
                            .unwrap();
                    }
                    if std::env::var_os("FILUME_CMP_DEBUG").is_some() {
                        eprintln!("p{} giro {} desloc {:?} pontos {}", i + 1, q, init, pts.len());
                    }
                    if q != 0 {
                        if let Ok(r) = img_b.rotate(q) {
                            img_b = r;
                        }
                        for r in ignore_b.chunks_mut(4) {
                            let t = rot_rect(q, [r[0], r[1], r[2], r[3]]);
                            r.copy_from_slice(&t);
                        }
                        for o in objs_b.iter_mut() {
                            o.1 = rot_rect(q, o.1);
                        }
                    }
                    // objetos idênticos (mesma assinatura) só acompanharam a página
                    let hb_set: HashSet<u64> = objs_b.iter().filter(|o| o.0 > 0).map(|o| o.2).collect();
                    let ha_set: HashSet<u64> = objs_a.iter().filter(|o| o.0 > 0).map(|o| o.2).collect();
                    for o in objs_a.iter().filter(|o| hb_set.contains(&o.2) && (o.1[2] - o.1[0]) * (o.1[3] - o.1[1]) < 0.5) {
                        ignore_a.extend_from_slice(&o.1);
                    }
                    for o in objs_b.iter().filter(|o| ha_set.contains(&o.2) && (o.1[2] - o.1[0]) * (o.1[3] - o.1[1]) < 0.5) {
                        ignore_b.extend_from_slice(&o.1);
                    }
                }
                let job = VisualJob {
                    pair: k,
                    pa: i,
                    pb: j,
                    img_a,
                    img_b,
                    ignore_a,
                    ignore_b,
                    scan: is_scan(&sa, i, &objs_a) || is_scan(&sb, j, &objs_b),
                    objs_a,
                    objs_b,
                    reflow: reflow || !same_size,
                    q,
                    init,
                };
                if tx.send(job).is_err() {
                    break;
                }
            }
            drop(tx);
            Ok(())
        });
        for v in rrx.iter() {
            changes.extend(v);
        }
        res?;
        changes.extend(moved_changes);
        stats.rendered_pairs = rendered;
        stats.identical_pages += equivalent;
        stats.reflowed_pages = reflowed_only;
    }
    step!(0.99, "Organizando o resultado");

    // 7. pares e ordem
    for c in changes.iter_mut() {
        if c.page_a.is_some() || c.page_b.is_some() {
            let k = c.page_a.map(|p| pair_of_a[p]).filter(|&k| k != usize::MAX).or_else(|| c.page_b.map(|p| pair_of_b[p]));
            if let Some(k) = k.filter(|&k| k != usize::MAX) {
                if matches!(c.kind, Kind::PageInserted | Kind::PageDeleted | Kind::PageMoved | Kind::PageSize) {
                    continue;
                }
                c.pair = k;
            }
        }
    }
    // texto de uma página inteira inserida/excluída já é a própria página
    let lone_a: HashSet<usize> = pairs.iter().filter(|p| p.b.is_none()).filter_map(|p| p.a).collect();
    let lone_b: HashSet<usize> = pairs.iter().filter(|p| p.a.is_none()).filter_map(|p| p.b).collect();
    let mut page_text: HashMap<(bool, usize), String> = HashMap::new();
    changes.retain(|c| match (c.kind, c.page_a, c.page_b) {
        (Kind::Deleted, Some(p), _) if lone_a.contains(&p) => {
            page_text.entry((false, p)).or_insert_with(|| c.text_a.clone());
            false
        }
        (Kind::Inserted, _, Some(p)) if lone_b.contains(&p) => {
            page_text.entry((true, p)).or_insert_with(|| c.text_b.clone());
            false
        }
        _ => true,
    });
    for c in changes.iter_mut() {
        match (c.kind, c.page_a, c.page_b) {
            (Kind::PageDeleted, Some(p), _) => c.text_a = page_text.remove(&(false, p)).unwrap_or_default(),
            (Kind::PageInserted, _, Some(p)) => c.text_b = page_text.remove(&(true, p)).unwrap_or_default(),
            _ => {}
        }
    }
    let ykey = |c: &Change| c.rects_a.first().or(c.rects_b.first()).map(|r| r[1]).unwrap_or(-1.0);
    changes.sort_by(|x, y| x.pair.cmp(&y.pair).then(ykey(x).total_cmp(&ykey(y))));
    for c in &changes {
        if let Some(p) = pairs.get_mut(c.pair) {
            p.changes += 1;
        }
    }
    stats.seconds = t0.elapsed().as_secs_f64();
    Ok(Report { pages_a: na, pages_b: nb, pairs, changes, stats })
}
