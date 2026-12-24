//! Área de edição: desenha só as linhas (e, em linhas gigantes, só as colunas)
//! que aparecem. Tudo é medido em células, como num terminal: cada caractere
//! ocupa 0, 1 ou 2 células, então cursor, seleção e quebra não dependem de
//! diagramar o texto inteiro. A rolagem é própria e em f64: o `ScrollArea` do
//! egui usa f32 e perde precisão com milhões de linhas.

use crate::buffer::{Buffer, Sel};
use crate::hl::{Folds, Highlighter};
use crate::diff::{Kind, KINDS};
use crate::lang::{Class, CLASSES};
use crate::spell::Spell;
use egui::{pos2, vec2, Align2, Color32, CursorIcon, Event, EventFilter, FontId, ImeEvent, Key, Painter, Pos2, Rect, Sense, Ui, Vec2};
use ropey::Rope;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const TAB: usize = 4;
pub const BAR: f32 = 14.0;
/// Linha maior que isto é tratada em trechos: uma célula por caractere.
const GIANT: usize = 4096;

/// "Sem número": linha que só existe do outro lado de uma comparação.
pub const GAP: u64 = u64::MAX;

/// Cores de fundo de uma comparação.
#[derive(Clone)]
pub struct Marks {
    pub kinds: Arc<Vec<Kind>>,
    /// Pedaços mudados dentro das linhas, em bytes.
    pub words: Arc<Vec<Range<usize>>>,
    pub fill: [Color32; KINDS],
    pub word: Color32,
}

#[derive(Clone)]
pub struct Look {
    pub text: Color32,
    pub muted: Color32,
    pub thumb: Color32,
    pub sel: Color32,
    pub hit: Color32,
    pub current: Color32,
    pub caret: Color32,
    pub pair: Color32,
    /// Uma cor por classe; `None` deixa tudo na cor do texto.
    pub code: Option<[Color32; CLASSES]>,
    pub size: f32,
    pub wrap: bool,
    pub numbers: bool,
    pub read_only: bool,
    /// Sem diálogo por cima: pode receber o teclado.
    pub active: bool,
    pub nums: Nums,
    pub marks: Option<Marks>,
    /// Corretor ortográfico e a cor do sublinhado.
    pub spell: Option<(Rc<Spell>, Color32)>,
}

/// De onde vêm os números das linhas.
#[derive(Clone, Default)]
pub enum Nums {
    #[default]
    Own,
    /// Trecho de um arquivo grande: a primeira linha daqui, se já se sabe, e o total.
    From(Option<u64>, u64),
    /// Linhas escolhidas por um filtro.
    List(Arc<Vec<u64>>),
    /// Lado de uma comparação: números (ou `GAP`) e o maior dos dois lados.
    Pair(Arc<Vec<u64>>, u64),
}

impl Nums {
    fn of(&self, l: usize) -> Option<u64> {
        match self {
            Nums::Own => Some(l as u64 + 1),
            Nums::From(a, _) => a.map(|a| a + l as u64 + 1),
            Nums::List(v) => v.get(l).map(|n| n + 1),
            Nums::Pair(v, _) => v.get(l).filter(|n| **n != GAP).map(|n| n + 1),
        }
    }
    fn last(&self, lines: usize) -> u64 {
        match self {
            Nums::Own => lines as u64,
            Nums::From(a, n) => (*n).max(a.unwrap_or(0) + lines as u64),
            Nums::List(v) => v.last().map_or(1, |n| n + 1),
            Nums::Pair(_, n) => *n,
        }
    }
    /// Dá para abrir o arquivo na linha do cursor.
    fn enters(&self) -> bool {
        matches!(self, Nums::List(_) | Nums::Pair(..))
    }
    /// Texto selecionado, sem as linhas que não são do arquivo.
    pub fn copied(&self, buf: &Buffer) -> String {
        let Nums::Pair(v, _) = self else { return buf.selected() };
        let (t, r) = (buf.text(), buf.sel.range());
        let mut s = String::new();
        for l in t.char_to_line(r.start)..=t.char_to_line(r.end) {
            if v.get(l).is_some_and(|n| *n != GAP) {
                let a = t.line_to_char(l);
                let b = a + t.line(l).len_chars();
                s.extend(t.slice(r.start.max(a)..r.end.min(b).max(r.start.max(a))).chunks());
            }
        }
        s
    }
}

#[derive(Default)]
pub struct Reply {
    /// Tentou mudar um texto só de leitura.
    pub denied: bool,
    pub zoom: f32,
    /// Nas linhas filtradas: abrir o arquivo nesta.
    pub enter: bool,
    pub ask: Ask,
    /// Palavra para o dicionário da pessoa.
    pub learn: Option<String>,
}

/// Pedido a quem cuida de um arquivo aberto por partes.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Ask {
    #[default]
    None,
    /// A tela chegou perto da ponta do trecho.
    Slide,
    /// Mostrar este byte do arquivo.
    Byte(u64),
    Home,
    End,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Drag {
    #[default]
    None,
    Char,
    Word(usize, usize),
    Line(usize, usize),
    /// Alt e arrastar: faixa e célula em que começou.
    Column(usize, usize, f64),
}

/// Posição do par já procurado: revisão, cursor e até onde havia cores.
type PairKey = (u64, usize, usize);

#[derive(Default)]
pub struct View {
    /// Primeira linha visível e quantas faixas dela já passaram.
    top: usize,
    sub: f64,
    col: f64,
    /// Maior linha já vista (define até onde rola para o lado).
    widest: usize,
    grab: f32,
    /// Coluna que as setas para cima e para baixo tentam manter.
    /// Uma por cursor, a principal primeiro.
    goal: Vec<usize>,
    drag: Drag,
    active_at: f64,
    pressed: Option<(f64, Pos2)>,
    preedit: String,
    pub reveal: bool,
    /// Junto com `reveal`: com folga em volta, e não rente à borda.
    pub middle: bool,
    /// Medidas do último quadro: célula, faixa e margem dos números.
    cell_w: f32,
    line_h: f32,
    margin: f32,
    cells: Cells,
    /// Cores e blocos, quando o texto é código.
    pub hl: Option<Highlighter>,
    folds: Rc<RefCell<Folds>>,
    /// "⋯" desenhados no último quadro: clicar abre.
    pills: Vec<(Rect, usize)>,
    pair: Option<(PairKey, Option<(usize, usize)>)>,
    late: bool,
    /// Faixas da linha do alto, se o fim está à vista e a fração pedida por `go_line`.
    top_rows: usize,
    at_end: bool,
    go: Option<f64>,
    checked: u64,
    /// Cabe tudo na tela.
    fits: bool,
    /// O texto é só o trecho `a..b` de um arquivo deste tamanho (bytes).
    pub outer: Option<(u64, u64, u64)>,
    /// Pôr a faixa deste caractere no alto, com esta fração já passada.
    put: Option<(usize, f64)>,
    /// Caractere em que começa a faixa do alto.
    top_char: usize,
    /// Texto do outro lado da comparação: cada linha ocupa aqui tantas faixas
    /// quantas a maior das duas.
    pub beside: Option<Rope>,
    /// Sem a barra vertical (a do outro lado vale pelos dois).
    pub bare: bool,
    /// Palavra errada em que o botão direito foi apertado, e a revisão.
    wrong: Option<(u64, Range<usize>, String)>,
}

/// Largura de cada caractere, em células.
#[derive(Default)]
pub struct Cells(RefCell<HashMap<char, u8>>, std::cell::Cell<u64>);

impl Cells {
    pub fn of(&self, ctx: &egui::Context, font: &FontId, c: char) -> usize {
        if matches!(c, ' '..='~' | '\u{a0}'..='\u{ac}' | '\u{ae}'..='\u{24f}') || c.is_control() {
            return 1;
        }
        let now = crate::fonts::epoch();
        if self.1.replace(now) != now {
            self.0.borrow_mut().clear();
        }
        *self.0.borrow_mut().entry(c).or_insert_with(|| {
            if unicode_width::UnicodeWidthChar::width(c) == Some(0) {
                return 0;
            }
            let (w, one, has) = ctx.fonts_mut(|f| (f.glyph_width(font, c), f.glyph_width(font, '0'), f.has_glyph(font, c)));
            if !has {
                crate::fonts::miss(c);
            }
            // folga: um traço um pouco mais largo não merece duas células
            ((w / one - 0.15).ceil().clamp(1.0, 4.0)) as u8
        }) as usize
    }
}

type Width<'a> = &'a dyn Fn(char) -> usize;

pub fn line_len(text: &Rope, l: usize) -> usize {
    let t = text.line(l);
    let mut n = t.len_chars();
    while n > 0 && matches!(t.char(n - 1), '\n' | '\r') {
        n -= 1;
    }
    n
}

/// Uma linha do arquivo dividida em faixas da tela.
pub struct Line {
    pub start: usize,
    pub len: usize,
    giant: bool,
    rows: Rows,
    /// Faixas vazias depois do texto.
    pad: usize,
}

enum Rows {
    /// Início de cada faixa, contado da linha.
    List(Vec<usize>),
    Every(usize),
}

impl Line {
    pub fn new(text: &Rope, l: usize, wrap: Option<usize>, w: Width) -> Line {
        let len = line_len(text, l);
        let giant = len > GIANT;
        let rows = match wrap {
            None => Rows::List(vec![0]),
            Some(cols) if giant => Rows::Every(cols.max(1)),
            Some(cols) => Rows::List(break_line(&text.line(l).chars().take(len).collect::<Vec<_>>(), cols.max(1), w)),
        };
        Line { start: text.line_to_char(l), len, giant, rows, pad: 0 }
    }
    pub fn count(&self) -> usize {
        self.own() + self.pad
    }
    fn own(&self) -> usize {
        match &self.rows {
            Rows::List(v) => v.len(),
            Rows::Every(n) => self.len.div_ceil(*n).max(1),
        }
    }
    /// Caracteres da faixa, contados do começo do texto.
    pub fn row(&self, r: usize) -> Range<usize> {
        if r >= self.own() {
            return self.start + self.len..self.start + self.len;
        }
        let (a, b) = match &self.rows {
            Rows::List(v) => (v[r], v.get(r + 1).copied().unwrap_or(self.len)),
            Rows::Every(n) => (r * n, ((r + 1) * n).min(self.len)),
        };
        self.start + a..self.start + b
    }
    fn row_of(&self, pos: usize) -> usize {
        let p = pos.saturating_sub(self.start).min(self.len);
        match &self.rows {
            Rows::List(v) => v.partition_point(|s| *s <= p) - 1,
            Rows::Every(n) => (p / n).min(self.own() - 1),
        }
    }
    fn width(&self, c: char, x: usize, w: Width) -> usize {
        match c {
            _ if self.giant => 1,
            '\t' => TAB - x % TAB,
            c => w(c),
        }
    }
    /// Célula em que `pos` fica dentro da faixa.
    fn cell(&self, text: &Rope, r: usize, pos: usize, w: Width) -> usize {
        let a = self.row(r).start;
        if self.giant {
            return pos - a;
        }
        text.slice(a..pos.max(a)).chars().fold(0, |x, c| x + self.width(c, x, w))
    }
    /// Caractere mais próximo da célula `cell`.
    fn at_cell(&self, text: &Rope, r: usize, cell: f64, w: Width) -> usize {
        let row = self.row(r);
        if self.giant {
            return (row.start + cell.round().max(0.0) as usize).min(row.end);
        }
        let mut x = 0;
        let mut p = row.start;
        for c in text.slice(row.clone()).chars() {
            let n = self.width(c, x, w);
            if x as f64 + n as f64 / 2.0 > cell {
                break;
            }
            x += n;
            p += 1;
        }
        // numa faixa quebrada, o fim pertence à faixa seguinte
        if p == row.end && r + 1 < self.own() { p - 1 } else { p }
    }
}

/// Quebra por palavras; espaços no fim da faixa podem passar da margem.
fn break_line(line: &[char], cols: usize, w: Width) -> Vec<usize> {
    let mut rows = vec![0];
    let (mut x, mut start, mut cut) = (0, 0, 0);
    let mut i = 0;
    while i < line.len() {
        let c = line[i];
        let n = if c == '\t' { TAB - x % TAB } else { w(c) };
        if x + n > cols && i > start && !c.is_whitespace() {
            start = if cut > start { cut } else { i };
            rows.push(start);
            x = 0;
            i = start;
            continue;
        }
        x += n;
        i += 1;
        if c.is_whitespace() || c == '-' {
            cut = i;
        }
    }
    rows
}

/// Desenha as colunas `from..from+count` da faixa a partir de `at`.
#[allow(clippy::too_many_arguments)]
pub fn paint_row(p: &Painter, text: &Rope, line: &Line, r: usize, from: usize, count: usize, at: Pos2, cw: f32, row_h: f32, font: &FontId, color: Color32, w: Width) {
    paint_colors(p, text, line, r, from, count, at, cw, row_h, font, &|_| color, w)
}

/// Como `paint_row`; `color` recebe a posição do caractere na faixa.
#[allow(clippy::too_many_arguments)]
fn paint_colors(p: &Painter, text: &Rope, line: &Line, r: usize, from: usize, count: usize, at: Pos2, cw: f32, row_h: f32, font: &FontId, color: &dyn Fn(usize) -> Color32, w: Width) {
    let mut range = line.row(r);
    let mut x = 0;
    if line.giant {
        range = (range.start + from).min(range.end)..(range.start + from + count).min(range.end);
        x = from;
    }
    let y = at.y + row_h / 2.0;
    let put = |s: &str, x: usize, color: Color32| {
        p.text(pos2(at.x + (x as f32 - from as f32) * cw, y), Align2::LEFT_CENTER, s, font.clone(), color);
    };
    // sequências comuns saem juntas; o resto, cada caractere na sua célula
    let (mut run, mut run_x, mut ink) = (String::new(), 0, Color32::TRANSPARENT);
    for (i, c) in text.slice(range).chars().enumerate() {
        let n = line.width(c, x, w);
        let seen = x + n > from && x < from + count;
        let plain = n == 1 && !c.is_control() && c != '\u{ad}' && (c.is_ascii() || matches!(c, '\u{a0}'..='\u{24f}'));
        let own = if seen && c != ' ' { color(i) } else { ink };
        if plain && seen {
            if own != ink && !run.is_empty() {
                put(&run, run_x, ink);
                run.clear();
            }
            if run.is_empty() {
                (run_x, ink) = (x, own);
            }
            run.push(c);
        } else {
            if !run.is_empty() {
                put(&run, run_x, ink);
                run.clear();
            }
            if seen && !c.is_whitespace() {
                let mut b = [0; 4];
                put(if c.is_control() { "·" } else { c.encode_utf8(&mut b) }, x - (n == 0 && x > 0) as usize, own);
            }
        }
        x += n;
        if x >= from + count {
            break;
        }
    }
    if !run.trim_end().is_empty() {
        put(run.trim_end(), run_x, ink);
    }
}

/// Classe de cada caractere da faixa, já decidindo o que é nome de função
/// (vem antes de parêntese) e nome de tipo (começa com maiúscula).
pub fn row_classes(hl: &Highlighter, text: &Rope, r: Range<usize>) -> Vec<Class> {
    let slice = text.slice(r.clone());
    let base = text.char_to_byte(r.start);
    let bytes: Vec<Class> = hl.classes(base..base + slice.len_bytes()).collect();
    let mut at = 0;
    let chars: Vec<char> = slice.chars().collect();
    let mut v: Vec<Class> = chars
        .iter()
        .map(|c| {
            let k = bytes.get(at).copied().unwrap_or(Class::Plain);
            at += c.len_utf8();
            k
        })
        .collect();
    if !hl.lang.guess {
        return v;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut i = 0;
    while i < v.len() {
        if v[i] != Class::Ident || !word(chars[i]) {
            i += 1;
            continue;
        }
        let e = (i..v.len()).find(|k| v[*k] != Class::Ident || !word(chars[*k])).unwrap_or(v.len());
        let what = if chars.get(e) == Some(&'(') {
            Class::Func
        } else if chars[i].is_uppercase() && chars[i..e].iter().any(|c| c.is_lowercase()) {
            Class::Type
        } else {
            Class::Ident
        };
        v[i..e].fill(what);
        i = e;
    }
    v
}

struct Grid<'a> {
    wrap: Option<usize>,
    w: Width<'a>,
    folds: Rc<RefCell<Folds>>,
    beside: Option<Rope>,
}

impl Grid<'_> {
    fn line(&self, t: &Rope, l: usize) -> Line {
        let mut x = Line::new(t, l, self.wrap, self.w);
        if let Some(o) = self.beside.as_ref().filter(|o| self.wrap.is_some() && l < o.len_lines()) {
            x.pad = Line::new(o, l, self.wrap, self.w).own().saturating_sub(x.own());
        }
        x
    }
    fn count(&self, t: &Rope, l: usize) -> usize {
        if self.wrap.is_none() { 1 } else { self.line(t, l).count() }
    }
    /// Quantas linhas estão à vista e qual é a última.
    fn visible(&self, t: &Rope) -> (usize, usize) {
        let f = self.folds.borrow();
        let n = f.visible(t.len_lines()).max(1);
        (n, f.line(n - 1).min(t.len_lines() - 1))
    }
    /// Próxima linha à vista, ou o fim do texto.
    fn after(&self, t: &Rope, l: usize) -> usize {
        let f = self.folds.borrow();
        t.line_to_char(f.line(f.index(l) + 1).min(t.len_lines()))
    }
    /// Anda `d` faixas; devolve também quantas não couberam no texto.
    fn step(&self, t: &Rope, mut l: usize, mut r: usize, d: i64) -> (usize, usize, u64) {
        let f = self.folds.borrow();
        if f.hides(l) {
            (l, r) = (f.line(f.index(l)), 0);
        }
        let count = f.visible(t.len_lines()).max(1);
        let mut i = f.index(l).min(count - 1);
        let mut left = d.unsigned_abs();
        if self.wrap.is_none() {
            let n = if d < 0 { i.saturating_sub(left as usize) } else { i.saturating_add(left as usize).min(count - 1) };
            return (f.line(n), 0, left - n.abs_diff(i) as u64);
        }
        if d < 0 {
            while left > r as u64 {
                if i == 0 {
                    return (0, 0, left - r as u64);
                }
                left -= r as u64 + 1;
                i -= 1;
                l = f.line(i);
                r = self.count(t, l) - 1;
            }
            (l, r - left as usize, 0)
        } else {
            loop {
                let room = (self.count(t, l) - 1).saturating_sub(r) as u64;
                if left <= room {
                    return (l, r + left as usize, 0);
                }
                if i + 1 >= count {
                    return (l, r + room as usize, left - room);
                }
                left -= room + 1;
                i += 1;
                l = f.line(i);
                r = 0;
            }
        }
    }
    fn place(&self, t: &Rope, pos: usize) -> (usize, usize, Line) {
        let l = t.char_to_line(pos);
        let line = self.line(t, l);
        (l, line.row_of(pos), line)
    }
}

impl View {
    /// Leva para as cores e as dobras o que mudou no texto.
    fn follow(&mut self, buf: &Buffer) {
        let Some(h) = &mut self.hl else {
            if !self.folds.borrow().is_empty() {
                self.folds.borrow_mut().set(vec![]);
            }
            return;
        };
        if let Some(c) = h.sync(buf.text(), buf.rev()) {
            self.folds.borrow_mut().shift(c);
        }
    }

    /// Analisa o texto inteiro agora (dobrar tudo precisa dele).
    fn finish(&mut self, buf: &Buffer) {
        self.follow(buf);
        if let Some(h) = &mut self.hl {
            h.run(0, Duration::from_secs(5));
        }
    }

    /// Linha (com fração) no alto da tela, e se o fim do texto está à vista.
    pub fn line(&self) -> (f64, bool) {
        (self.top as f64 + (self.sub / self.top_rows.max(1) as f64).min(0.999), self.at_end)
    }
    pub fn go_line(&mut self, l: f64) {
        self.top = l.max(0.0) as usize;
        self.go = Some(l.max(0.0).fract());
    }
    pub fn go_end(&mut self) {
        (self.top, self.go) = (usize::MAX / 2, None);
    }

    /// O fim do texto está à vista.
    pub fn tail(&self) -> bool {
        self.at_end || self.fits
    }
    /// Caractere do alto da tela e a fração da faixa que já passou.
    pub fn top_at(&self) -> (usize, f64) {
        (self.top_char, self.sub.fract())
    }
    pub fn put_top(&mut self, c: usize, frac: f64) {
        self.put = Some((c, frac));
        self.go = None;
        // um arraste em andamento segue pela seleção, que já está no trecho novo
        if self.drag != Drag::None {
            self.drag = Drag::Char;
        }
    }

    /// Alto da tela e coluna, para dois lados andarem juntos.
    pub fn place(&self) -> (usize, f64, f64) {
        (self.top, self.sub, self.col)
    }
    pub fn set_place(&mut self, p: (usize, f64, f64)) {
        (self.top, self.sub, self.col) = p;
    }

    /// Palavras erradas da linha `l`, em caracteres do texto.
    fn misspelt(&self, s: &Spell, t: &Rope, l: usize) -> Vec<Range<usize>> {
        let start = t.line_to_char(l);
        let line = t.line(l);
        if line.len_chars() > GIANT + 2 {
            return vec![];
        }
        s.wrong(&line.to_string(), &|c| self.is_code(t, start + c)).into_iter().map(|r| start + r.start..start + r.end).collect()
    }
    /// Código e endereços dentro de um Markdown não passam pelo corretor.
    pub fn is_code(&self, t: &Rope, c: usize) -> bool {
        self.hl.as_ref().is_some_and(|h| matches!(h.class(t.char_to_byte(c)), Class::Text | Class::Attr))
    }

    /// Dá para dobrar a partir da linha `l`? Numa comparação, não: os lados
    /// sairiam de alinhamento.
    fn header(&self, l: usize) -> bool {
        self.beside.is_none() && self.hl.as_ref().is_some_and(|h| h.header(l))
    }
    /// Dois lados rolam até a mesma coluna.
    pub fn share_width(&mut self, o: &View) {
        self.widest = self.widest.max(o.widest);
    }

    pub fn can_fold(&self) -> bool {
        self.hl.is_some()
    }

    fn toggle_fold(&mut self, buf: &mut Buffer, l: usize) {
        let mut f = self.folds.borrow_mut();
        if f.folded(l) {
            return f.remove(l);
        }
        if let Some(h) = self.hl.as_ref().filter(|h| h.header(l)) {
            f.add(l, h.block_end(l));
        }
        drop(f);
        self.leave_hidden(buf);
    }

    /// Dobra (ou abre) o bloco em que o cursor está.
    pub fn fold_here(&mut self, buf: &mut Buffer, fold: bool) {
        self.finish(buf);
        let Some(h) = &self.hl else { return };
        let l = buf.text().char_to_line(buf.sel.head);
        if fold {
            let f = self.folds.borrow();
            let to = h.blocks().into_iter().filter(|b| b.0 <= l && l <= b.1 && !f.folded(b.0)).max_by_key(|b| b.0);
            drop(f);
            if let Some((a, _)) = to {
                self.toggle_fold(buf, a);
            }
        } else {
            self.folds.borrow_mut().remove(l);
        }
        self.reveal = true;
    }

    pub fn fold_all(&mut self, buf: &mut Buffer, fold: bool) {
        self.finish(buf);
        let v = if fold { self.hl.as_ref().map(|h| h.blocks()).unwrap_or_default() } else { vec![] };
        self.folds.borrow_mut().set(v);
        self.leave_hidden(buf);
        self.reveal = true;
    }

    /// Cursor dentro do que acabou de ser dobrado vai para a linha à vista.
    fn leave_hidden(&mut self, buf: &mut Buffer) {
        let f = self.folds.borrow();
        let out = |p: usize| {
            let l = buf.text().char_to_line(p);
            if f.hides(l) { buf.line_end(f.line(f.index(l))) } else { p }
        };
        let mut v = vec![buf.sel];
        v.extend(buf.others());
        let new: Vec<Sel> = v.iter().map(|s| Sel { anchor: out(s.anchor), head: out(s.head) }).collect();
        if new != v {
            buf.set_sels(new, 0);
        }
    }

    /// Move todos os cursores.
    fn go(buf: &mut Buffer, extend: bool, f: impl Fn(&Buffer, usize, Sel) -> usize) {
        let i = std::cell::Cell::new(0);
        buf.move_each(extend, |b, s| f(b, i.replace(i.get() + 1), s));
    }

    pub fn show(&mut self, ui: &mut Ui, buf: &mut Buffer, hits: &[Range<usize>], look: &Look) -> Reply {
        let mut reply = Reply::default();
        let ctx = ui.ctx().clone();
        let font = FontId::monospace(look.size);
        let (cw, row_h) = ui.fonts_mut(|f| (f.glyph_width(&font, '0'), (f.row_height(&font) * 1.2).round()));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size().max(vec2(40.0, 40.0)), Sense::click_and_drag());
        self.follow(buf);
        // coluna das setas de dobrar
        let chev = if self.hl.is_some() && self.beside.is_none() { 1.7 * cw } else { 0.0 };
        let gutter = chev + if look.numbers { (((look.nums.last(buf.text().len_lines()).max(1).ilog10() + 1).max(3)) as f32 + 2.5) * cw } else { 10.0 };
        (self.cell_w, self.line_h, self.margin) = (cw, row_h, gutter);
        let area = Rect::from_min_max(pos2(rect.left() + gutter, rect.top()), pos2(rect.right() - BAR, rect.bottom() - if look.wrap { 0.0 } else { BAR }));
        let rows = (area.height() / row_h).max(1.0) as f64;
        let cols = (area.width() / cw).max(4.0) as f64;
        // tira a tabela de larguras do `self` para poder mudar o resto
        let cells = std::mem::take(&mut self.cells);
        let w = |c: char| cells.of(&ctx, &font, c);
        let grid = Grid { wrap: look.wrap.then_some(cols as usize), w: &w, folds: self.folds.clone(), beside: self.beside.clone() };
        let now = ctx.input(|i| i.time);

        // ---- foco e teclado
        if !look.active {
            resp.surrender_focus();
        } else if resp.is_pointer_button_down_on() || ctx.memory(|m| m.focused().is_none()) {
            resp.request_focus();
        }
        let focus = resp.has_focus();
        if focus {
            let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: false };
            ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
            for e in ctx.input(|i| i.filtered_events(&filter)) {
                let (sel, n, rev) = (buf.sel, buf.others().len(), buf.rev());
                self.event(&ctx, e, buf, &grid, rows, look, &mut reply);
                if buf.rev() != rev {
                    self.follow(buf);
                }
                if buf.sel != sel || buf.others().len() != n || buf.rev() != rev {
                    self.reveal = true;
                    self.active_at = now;
                }
            }
        }
        if look.active && buf.many() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            buf.select(buf.sel);
            self.reveal = true;
        }

        // ---- rolagem
        if resp.contains_pointer() {
            let (d, zoom) = ctx.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            reply.zoom = if zoom == 1.0 { 0.0 } else { zoom };
            self.col -= (d.x / cw) as f64;
            self.scroll(&grid, buf.text(), -(d.y / row_h) as f64);
        }

        // ---- mouse
        let text = buf.text().clone();
        let at = |v: &View, p: Pos2, buf: &Buffer| -> usize {
            let r = ((p.y - area.top()) / row_h) as f64 + v.sub;
            let (l, r, left) = grid.step(&text, v.top, 0, r.floor() as i64);
            if left > 0 && p.y > area.center().y {
                return text.len_chars();
            }
            let q = grid.line(&text, l).at_cell(&text, r, ((p.x - area.left()) / cw) as f64 + v.col, &w);
            // nunca no meio de um caractere composto
            let b = buf.prev(q);
            if q > 0 && buf.next(b) > q { b } else { q }
        };
        // faixa (linha, faixa) e célula sob o ponteiro, para a seleção em coluna
        let spot = |v: &View, p: Pos2| {
            let (l, r, _) = grid.step(&text, v.top, 0, (((p.y - area.top()) / row_h) as f64 + v.sub).floor() as i64);
            (l, r, (((p.x - area.left()) / cw) as f64 + v.col).max(0.0))
        };
        let (press, shift, alt, pointer) = ctx.input(|i| (i.pointer.primary_pressed(), i.modifiers.shift, i.modifiers.alt, i.pointer.interact_pos()));
        if let Some(p) = pointer.filter(|_| resp.contains_pointer()) {
            // as barras de rolagem ficam dentro desta área, mas não são texto
            let in_text = p.x >= area.left() - 4.0 && p.x < area.right() && p.y < area.bottom();
            let in_gutter = p.x < area.left() - 4.0 && p.y < area.bottom();
            let pill = self.pills.iter().find(|x| in_text && x.0.contains(p)).map(|x| x.1);
            let fold = pill.or_else(|| {
                let l = (in_gutter && p.x >= area.left() - chev - 2.0).then(|| spot(self, p)).filter(|s| s.1 == 0)?.0;
                (self.folds.borrow().folded(l) || self.header(l)).then_some(l)
            });
            if fold.is_some() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            } else if in_text {
                ctx.set_cursor_icon(CursorIcon::Text);
            }
            let (in_text, in_gutter) = (in_text && fold.is_none(), in_gutter && fold.is_none());
            if let (true, Some(l)) = (press, fold) {
                self.toggle_fold(buf, l);
                self.pressed = None;
            }
            if press && alt && in_text {
                let (l, r, x) = spot(self, p);
                self.drag = Drag::Column(l, r, x);
                buf.toggle_caret(at(self, p, buf));
                self.goal.clear();
                self.active_at = now;
            } else if press && (in_text || in_gutter) {
                let q = at(self, p, buf);
                let l = text.char_to_line(q);
                let whole = (text.line_to_char(l), grid.after(&text, l));
                if in_gutter || resp.triple_clicked() {
                    self.drag = Drag::Line(whole.0, whole.1);
                    // já no aperto: um clique rápido solta no mesmo quadro
                    buf.select(Sel { anchor: whole.0, head: whole.1 });
                } else {
                    self.drag = Drag::Char;
                    buf.move_to(q, shift);
                }
                self.goal.clear();
                self.active_at = now;
            }
            if in_text && ctx.input(|i| i.pointer.secondary_pressed()) {
                let q = at(self, p, buf);
                if !buf.sels().iter().any(|s| s.range().contains(&q)) {
                    buf.move_to(q, false);
                }
                self.wrong = look.spell.as_ref().and_then(|(s, _)| {
                    let l = text.char_to_line(q);
                    let r = self.misspelt(s, &text, l).into_iter().find(|r| r.start <= q && q <= r.end)?;
                    let w = text.slice(r.clone()).to_string();
                    Some((buf.rev(), r, w))
                });
            }
            if resp.double_clicked() && in_text && !alt {
                let r = buf.word_at(at(self, p, buf));
                buf.select(Sel { anchor: r.start, head: r.end });
            }
            if resp.triple_clicked() && in_text && !alt {
                let l = text.char_to_line(at(self, p, buf));
                buf.select(Sel { anchor: text.line_to_char(l), head: grid.after(&text, l) });
            }
            // segundo toque seguido, ainda apertado: arrastar estende por palavras
            if press && in_text && !alt {
                if self.pressed.is_some_and(|(t, q)| now - t < 0.35 && q.distance(p) < 6.0) {
                    let r = buf.word_at(at(self, p, buf));
                    self.drag = Drag::Word(r.start, r.end);
                }
                self.pressed = Some((now, p));
            }
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.drag = Drag::None;
        }
        if let (Some(p), true) = (pointer, self.drag != Drag::None) {
            if let Drag::Column(l, r, x) = self.drag {
                let to = spot(self, p);
                if resp.dragged() && ((l, r) != (to.0, to.1) || (to.2 - x).abs() >= 0.5) {
                    let (from, end) = if (l, r) <= (to.0, to.1) { ((l, r), (to.0, to.1)) } else { ((to.0, to.1), (l, r)) };
                    let (mut v, mut main, mut now) = (Vec::new(), 0, from);
                    while now <= end && v.len() < 5000 {
                        let line = grid.line(&text, now.0);
                        let row = line.row(now.1);
                        // linhas que não chegam até a coluna ficam de fora
                        if from == end || line.cell(&text, now.1, row.end, &w) as f64 + 0.5 >= x.min(to.2) {
                            if now == (to.0, to.1) {
                                main = v.len();
                            }
                            v.push(Sel { anchor: line.at_cell(&text, now.1, x, &w), head: line.at_cell(&text, now.1, to.2, &w) });
                        }
                        let s = grid.step(&text, now.0, now.1, 1);
                        if s.2 > 0 {
                            break;
                        }
                        now = (s.0, s.1);
                    }
                    if v.is_empty() {
                        v.push(Sel::at(at(self, p, buf)));
                    }
                    buf.set_sels(v, main);
                    if !area.y_range().contains(p.y) {
                        self.reveal = true;
                        ctx.request_repaint();
                    }
                }
            } else if resp.dragged() || matches!(self.drag, Drag::Line(..)) {
                let q = at(self, p, buf);
                let (a, b) = match self.drag {
                    Drag::Word(a, b) => {
                        let r = buf.word_at(q);
                        if q < a { (b, r.start) } else { (a, r.end.max(b)) }
                    }
                    Drag::Line(a, b) => {
                        let l = text.char_to_line(q);
                        if q < a { (b, text.line_to_char(l)) } else { (a, grid.after(&text, l).max(b)) }
                    }
                    _ => (buf.sel.anchor, q),
                };
                buf.select(Sel { anchor: a, head: b });
                if !area.y_range().contains(p.y) || !look.wrap && !area.x_range().contains(p.x) {
                    self.reveal = true;
                    ctx.request_repaint();
                }
            }
        }
        // o ponteiro acima da primeira faixa precisa puxar a tela junto
        if self.drag != Drag::None && self.reveal {
            if let Some(p) = pointer {
                if p.y < area.top() {
                    self.scroll(&grid, &text, -1.0);
                } else if p.y > area.bottom() {
                    self.scroll(&grid, &text, 1.0);
                }
            }
            self.reveal = !look.wrap;
        }

        // ---- limites, cursor à vista e barras
        let text = buf.text().clone();
        let lines = text.len_lines();
        if self.reveal {
            self.folds.borrow_mut().show(text.char_to_line(buf.sel.head));
        }
        let (seen, end_line) = grid.visible(&text);
        if let Some((c, f)) = self.put.take() {
            let (l, r, _) = grid.place(&text, c.min(text.len_chars()));
            (self.top, self.sub) = (l, r as f64 + f);
        }
        if let Some(f) = self.go.take().filter(|_| self.top <= end_line) {
            self.sub = f * grid.count(&text, self.top) as f64;
        }
        if self.top > end_line {
            (self.top, self.sub) = (end_line, 0.0);
        } else if self.folds.borrow().hides(self.top) {
            (self.top, self.sub) = (grid.step(&text, self.top, 0, 0).0, 0.0);
        }
        let n = rows.floor() as i64;
        let max = {
            let (l, r, left) = grid.step(&text, end_line, grid.count(&text, end_line) - 1, -n);
            if left > 0 { (0, 0.0) } else { (l, r as f64 + 1.0 - rows.fract()) }
        };
        let (cl, cr, caret_line) = grid.place(&text, buf.sel.head);
        let cx = caret_line.cell(&text, cr, buf.sel.head, &w);
        if std::mem::take(&mut self.reveal) {
            let first = (self.top, self.sub.ceil() as usize);
            let middle = std::mem::take(&mut self.middle);
            let end = grid.step(&text, self.top, self.sub.floor() as usize, if middle { n * 2 / 3 } else { n - 1 });
            if (cl, cr) < first || (cl, cr) > (end.0, end.1) {
                let far = grid.folds.borrow().index(cl).abs_diff(grid.folds.borrow().index(self.top)) > 3 * n as usize;
                let back = if middle { n / 3 } else if far { n / 2 } else if (cl, cr) < first { 0 } else { n - 1 };
                let t = grid.step(&text, cl, cr, -back);
                (self.top, self.sub) = (t.0, t.1 as f64 + if back == n - 1 && t.2 == 0 { 1.0 - rows.fract() } else { 0.0 });
                self.scroll(&grid, &text, 0.0);
            }
            if look.wrap {
                self.col = 0.0;
            } else {
                let x = cx as f64;
                if x < self.col + 2.0 {
                    self.col = x - 4.0;
                } else if x > self.col + cols - 2.0 {
                    self.col = x - cols + 6.0;
                }
            }
            self.widest = self.widest.max(cx);
        }
        let part = |(l, s): (usize, f64)| if l >= lines { seen as f64 } else { grid.folds.borrow().index(l) as f64 + s / grid.count(&text, l) as f64 };
        let max_v = part(max);
        let (end, tint) = (if look.wrap { 0.0 } else { BAR }, (look.muted, look.thumb));
        self.fits = max_v <= 0.0;
        if let Some((a, b, size)) = self.outer {
            // a barra é do arquivo inteiro, em bytes
            let bytes = text.len_bytes().max(1) as f64;
            let k = (b - a) as f64 / bytes;
            let pos = |(l, s): (usize, f64)| {
                let (x, y) = (text.line_to_byte(l.min(lines)), text.line_to_byte((l + 1).min(lines)));
                a as f64 + (x as f64 + (y - x) as f64 * s / grid.count(&text, l.min(lines - 1)) as f64) * k
            };
            let now = pos((self.top, self.sub));
            let bottom = grid.step(&text, self.top, self.sub as usize, n + 1);
            let view = (pos((bottom.0, bottom.1 as f64)) - now).max(1.0);
            let max_b = if b >= size { pos(max) } else { size as f64 - view };
            if let Some(v) = bar(ui, &mut self.grab, true, rect, now, max_b, view, end, tint) {
                if v >= a as f64 && v <= if b >= size { max_b } else { b as f64 - 2.0 * view } {
                    let at = ((v - a as f64) / k).min(bytes) as usize;
                    let (l, r, _) = grid.place(&text, text.byte_to_char(at));
                    (self.top, self.sub) = (l, r as f64);
                } else {
                    reply.ask = Ask::Byte(v as u64);
                }
            } else if a > 3 && now - (a as f64) < (b - a) as f64 / 8.0 || b < size && b as f64 - now - view < (b - a) as f64 / 8.0 {
                reply.ask = Ask::Slide;
            }
        } else if let Some(v) = (!self.bare).then(|| bar(ui, &mut self.grab, true, rect, part((self.top, self.sub)), max_v, seen as f64 - max_v, end, tint)).flatten() {
            self.top = grid.folds.borrow().line(v.floor() as usize).min(end_line);
            self.sub = v.fract() * grid.count(&text, self.top) as f64;
        }
        if (self.top, self.sub) > max {
            (self.top, self.sub) = max;
            self.scroll(&grid, &text, 0.0);
        }
        self.at_end = (self.top, self.sub) >= max && max_v > 0.0;
        self.top_rows = grid.count(&text, self.top);
        {
            let line = grid.line(&text, self.top);
            self.top_char = line.row((self.sub as usize).min(line.count() - 1)).start;
        }
        let max_col = if look.wrap { 0.0 } else { (self.widest as f64 + 4.0 - cols).max(0.0) };
        if let Some(v) = bar(ui, &mut self.grab, false, rect, self.col, max_col, cols, end, tint) {
            self.col = v;
        }
        self.col = self.col.clamp(0.0, max_col);

        // ---- cores: o que está na tela agora, o resto nos próximos quadros
        if let Some(h) = &mut self.hl {
            // o primeiro quadro de um arquivo grande sai antes das cores
            if self.late || text.len_bytes() < 1 << 20 {
                let end = grid.step(&text, self.top, 0, n + self.sub as i64 + 2).0 + 1;
                if !h.run(text.line_to_byte(end.min(lines)), Duration::from_millis(6)) {
                    ctx.request_repaint();
                } else if self.checked != buf.rev() {
                    self.checked = buf.rev();
                    self.folds.borrow_mut().check(h);
                }
            } else {
                ctx.request_repaint();
            }
        }
        self.late = true;
        let pair = self.hl.as_ref().filter(|_| buf.sel.is_empty() && !buf.many()).and_then(|h| {
            let key = (buf.rev(), buf.sel.head, h.ready());
            if self.pair.as_ref().is_none_or(|p| p.0 != key) {
                let quiet = |p: usize| matches!(h.class(text.char_to_byte(p)), Class::Text | Class::Comment);
                self.pair = Some((key, buf.pair_at(buf.sel.head, &|a, b| quiet(a) == quiet(b))));
            }
            self.pair.as_ref()?.1
        });

        // ---- desenho
        let p = ui.painter_at(rect);
        let tp = p.with_clip_rect(Rect::from_min_max(pos2(area.left() - 2.0, area.top()), area.max));
        let (from, frac) = (self.col.floor() as usize, self.col.fract() as f32);
        let x_of = |c: usize| area.left() + (c as f32 - from as f32 - frac) * cw;
        let sels = buf.sels();
        self.pills.clear();
        let mut y = area.top() - self.sub.fract() as f32 * row_h;
        let (mut l, mut r) = (self.top, self.sub.floor() as usize);
        let (mut caret, mut more) = (None, Vec::new());
        while l < lines && y < area.bottom() {
            let line = grid.line(&text, l);
            let kind = look.marks.as_ref().and_then(|m| Some((m, *m.kinds.get(l)?)));
            let wrong = look.spell.as_ref().filter(|_| line.len <= GIANT).map(|(s, c)| (self.misspelt(s, &text, l), *c));
            while r < line.count() && y < area.bottom() {
                let row = line.row(r);
                let last = r + 1 == line.count();
                if let Some((m, k)) = kind.filter(|k| k.1 != Kind::Same) {
                    p.rect_filled(Rect::from_min_max(pos2(rect.left(), y), pos2(area.right(), y + row_h)), 0.0, m.fill[k as usize]);
                    if k == Kind::Changed && !row.is_empty() {
                        let (a, b) = (text.char_to_byte(row.start), text.char_to_byte(row.end));
                        let i = m.words.partition_point(|h| h.end <= a);
                        for h in m.words[i..].iter().take_while(|h| h.start < b) {
                            let (a, b) = (line.cell(&text, r, text.byte_to_char(h.start.max(a)), &w), line.cell(&text, r, text.byte_to_char(h.end.min(b)), &w));
                            tp.rect_filled(Rect::from_min_max(pos2(x_of(a), y + 1.0), pos2(x_of(b), y + row_h - 1.0)), 3.0, m.word);
                        }
                    }
                }
                if l == cl && buf.sel.is_empty() && !buf.many() && kind.is_none_or(|k| k.1 == Kind::Same) {
                    p.rect_filled(Rect::from_min_max(pos2(rect.left(), y), pos2(area.right(), y + row_h)), 0.0, look.current);
                }
                if look.numbers && r == 0 {
                    let c = if l == cl { look.text } else { look.muted };
                    if let Some(n) = look.nums.of(l) {
                        p.text(pos2(area.left() - chev - 1.5 * cw + if chev > 0.0 { 0.7 * cw } else { 0.0 }, y + row_h / 2.0), Align2::RIGHT_CENTER, n, font.clone(), c);
                    }
                }
                let folded = self.folds.borrow().folded(l);
                if r == 0 && (folded || self.header(l)) {
                    let c = pos2(area.left() - 0.5 * chev - 3.0, y + row_h / 2.0);
                    let hover = pointer.is_some_and(|q| q.x < area.left() - 4.0 && q.y >= y && q.y < y + row_h);
                    let icon = if folded { filume_ui::icons::CARET_RIGHT } else { filume_ui::icons::CARET_DOWN };
                    p.text(c, Align2::CENTER_CENTER, icon, FontId::proportional(look.size * 0.85), if folded || hover { look.text } else { look.muted });
                }
                let mark = |a: usize, b: usize, eol: bool, c: Color32| {
                    let (a, b) = (line.cell(&text, r, a, &w), line.cell(&text, r, b, &w));
                    let end = x_of(b) + if eol { cw * 0.6 } else { 0.0 };
                    tp.rect_filled(Rect::from_min_max(pos2(x_of(a), y), pos2(end, y + row_h)), 3.0, c);
                };
                if !hits.is_empty() && !row.is_empty() {
                    let (a, b) = (text.char_to_byte(row.start), text.char_to_byte(row.end));
                    let i = hits.partition_point(|h| h.end <= a);
                    for h in hits[i..].iter().take_while(|h| h.start < b).take(2000) {
                        mark(text.byte_to_char(h.start.max(a)), text.byte_to_char(h.end.min(b)), false, look.hit);
                    }
                }
                if let Some((a, b)) = pair {
                    for q in [a, b] {
                        if row.contains(&q) {
                            mark(q, q + 1, false, look.pair);
                        }
                    }
                }
                let i = sels.partition_point(|s| s.range().end < row.start);
                for s in sels[i..].iter().take_while(|s| s.range().start <= row.end) {
                    let q = s.range();
                    let eol = last && q.end > row.end;
                    if !q.is_empty() && q.end > row.start && (q.start < row.end || eol) {
                        mark(q.start.max(row.start), q.end.min(row.end), eol, look.sel);
                    }
                    if *s != buf.sel && s.head >= row.start && (s.head < row.end || last && s.head == row.end) {
                        more.push(pos2(x_of(line.cell(&text, r, s.head, &w)).min(area.right() - 1.0), y));
                    }
                }
                // uma linha gigante só tem as cores da parte que aparece
                let seen = if line.giant { (row.start + from).min(row.end)..(row.start + from + cols as usize + 2).min(row.end) } else { row.clone() };
                let kinds = match (&self.hl, &look.code) {
                    (Some(h), Some(_)) => row_classes(h, &text, seen),
                    _ => vec![],
                };
                let ink = |i: usize| match (&look.code, kinds.get(i)) {
                    (Some(c), Some(k)) => c[*k as usize],
                    _ if kind.is_some_and(|k| k.1 == Kind::Skip) => look.muted,
                    _ => look.text,
                };
                paint_colors(&tp, &text, &line, r, from, cols as usize + 2, pos2(x_of(from), y), cw, row_h, &font, &ink, &w);
                for e in wrong.iter().flat_map(|x| &x.0).filter(|e| e.start < row.end && e.end > row.start) {
                    // a palavra que está sendo escrita ainda não conta
                    if focus && !look.read_only && buf.sel == Sel::at(e.end) {
                        continue;
                    }
                    let (a, b) = (x_of(line.cell(&text, r, e.start.max(row.start), &w)), x_of(line.cell(&text, r, e.end.min(row.end), &w)));
                    if b <= area.left() || a >= area.right() {
                        continue;
                    }
                    let base = y + row_h - 2.5;
                    let n = ((b - a) / 2.5).ceil().max(2.0) as usize;
                    let v = (0..=n).map(|i| pos2((a + i as f32 * 2.5).min(b), base + if i % 2 == 0 { 1.2 } else { -1.2 })).collect();
                    tp.add(egui::Shape::line(v, egui::Stroke::new(1.2_f32, wrong.as_ref().unwrap().1)));
                }
                if folded && last {
                    let x = x_of(line.cell(&text, r, row.end, &w)) + cw;
                    let pill = Rect::from_min_size(pos2(x, y + row_h * 0.2), vec2(2.6 * cw, row_h * 0.62));
                    let hover = pointer.is_some_and(|q| pill.contains(q));
                    tp.rect_filled(pill, pill.height() / 2.0, if hover { look.sel } else { look.pair });
                    for k in [-1.0, 0.0, 1.0] {
                        tp.circle_filled(pill.center() + vec2(k * cw * 0.55, 0.0), (cw * 0.13).max(1.0), look.text);
                    }
                    self.pills.push((pill, l));
                }
                if !look.wrap {
                    self.widest = self.widest.max(if line.giant { line.len } else { line.cell(&text, r, row.end, &w) });
                }
                if (l, r) == (cl, cr) {
                    caret = Some(pos2(x_of(cx).min(area.right() - 1.0), y));
                }
                y += row_h;
                r += 1;
            }
            let s = grid.step(&text, l, usize::MAX, 1);
            l = if s.2 > 0 { lines } else { s.0 };
            r = 0;
        }
        if caret.is_none() && !more.is_empty() {
            // a principal saiu da tela: outra faz as vezes dela ao piscar
            caret = more.pop();
        }
        if let (Some(c), true) = (caret, focus) {
            let rect = Rect::from_min_size(c + vec2(-0.5, 1.0), vec2(2.0, row_h - 2.0));
            let mut end = rect;
            if !self.preedit.is_empty() {
                // composição do teclado (IME): mostrada, ainda não entrou no texto
                let g = tp.layout_no_wrap(self.preedit.clone(), font.clone(), look.text);
                let b = Rect::from_min_size(c, vec2(g.size().x, row_h));
                tp.rect_filled(b, 2.0, look.sel);
                tp.galley(pos2(c.x, b.center().y - g.size().y / 2.0), g, look.text);
                tp.hline(b.x_range(), b.bottom() - 1.0, egui::Stroke::new(1.0_f32, look.text));
                end = rect.translate(vec2(b.width(), 0.0));
            }
            let t = now - self.active_at;
            let blink = 0.53;
            if t < blink || (t / blink) as i64 % 2 == 0 {
                tp.rect_filled(end, 0.0, look.caret);
                for c in &more {
                    tp.rect_filled(Rect::from_min_size(*c + vec2(-0.5, 1.0), vec2(2.0, row_h - 2.0)), 0.0, look.caret);
                }
            }
            if ctx.input(|i| i.focused) {
                ctx.request_repaint_after_secs((blink - t.max(0.0) % blink) as f32 + 0.005);
            }
            if !look.read_only {
                ctx.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect: area, cursor_rect: end }));
            }
        }
        // leitor de tela: a linha do cursor é o valor do campo
        resp.widget_info(|| {
            let line: String = text.line(cl).chars().take(1000).filter(|c| !matches!(c, '\n' | '\r')).collect();
            egui::WidgetInfo { label: Some(format!("Texto, linha {}", cl + 1)), current_text_value: Some(line), ..egui::WidgetInfo::new(egui::WidgetType::TextEdit) }
        });
        self.menu(&resp, buf, look, &mut reply);
        self.cells = cells;
        reply
    }

    fn menu(&mut self, resp: &egui::Response, buf: &mut Buffer, look: &Look, reply: &mut Reply) {
        resp.context_menu(|ui| {
            use filume_ui::{icons, widgets::menu_item_enabled as item};
            let (some, edit) = (buf.any_selected(), !look.read_only);
            if let (Some((s, _)), Some((rev, r, word))) = (&look.spell, &self.wrong) {
                if *rev == buf.rev() && !s.right(word) {
                    match s.ideas(ui.ctx(), word) {
                        None => {
                            item(ui, "\u{2003}", "Procurando sugestões…", false);
                        }
                        Some(v) if v.is_empty() => {
                            item(ui, "\u{2003}", "Sem sugestões", false);
                        }
                        Some(v) => {
                            for x in v {
                                if item(ui, "\u{2003}", &x, edit).clicked() {
                                    buf.replace(r.clone(), &x, crate::buffer::Kind::Other);
                                    self.reveal = true;
                                    ui.close();
                                }
                            }
                        }
                    }
                    if item(ui, icons::PLUS, "Adicionar ao meu dicionário", true).clicked() {
                        reply.learn = Some(word.clone());
                        ui.close();
                    }
                    ui.separator();
                }
            }
            if look.nums.enters() && item(ui, icons::ARROW_RIGHT, "Ver no arquivo (Enter)", true).clicked() {
                reply.enter = true;
                ui.close();
            }
            if item(ui, icons::CUT, "Recortar", some && edit).clicked() {
                ui.ctx().copy_text(buf.selected());
                buf.cut();
                ui.close();
            }
            if item(ui, icons::COPY, "Copiar", some).clicked() {
                ui.ctx().copy_text(look.nums.copied(buf));
                ui.close();
            }
            if item(ui, icons::CLIPBOARD_TEXT, "Colar", edit).clicked() {
                resp.request_focus();
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                ui.close();
            }
            if item(ui, icons::SELECT_ALL, "Selecionar tudo", true).clicked() {
                buf.select(Sel { anchor: 0, head: buf.text().len_chars() });
                ui.close();
            }
        });
    }

    fn scroll(&mut self, grid: &Grid, t: &Rope, d: f64) {
        let v = self.sub + d;
        self.top = self.top.min(t.len_lines() - 1);
        let (l, r, left) = grid.step(t, self.top, 0, v.floor() as i64);
        self.top = l;
        self.sub = if left > 0 && v < 0.0 { 0.0 } else { r as f64 + v - v.floor() };
    }

    #[allow(clippy::too_many_arguments)]
    fn event(&mut self, ctx: &egui::Context, e: Event, buf: &mut Buffer, grid: &Grid, rows: f64, look: &Look, reply: &mut Reply) {
        let edit = !look.read_only;
        let goal = std::mem::take(&mut self.goal);
        match e {
            Event::Copy | Event::Cut if buf.any_selected() => {
                ctx.copy_text(look.nums.copied(buf));
                if e == Event::Cut {
                    if edit { buf.cut() } else { reply.denied = true }
                }
            }
            Event::Paste(s) if edit => buf.paste(&s),
            Event::Text(s) | Event::Ime(ImeEvent::Commit(s)) if !s.is_empty() && s != "\n" && s != "\r" => {
                self.preedit.clear();
                if edit { buf.type_text(&s) } else { reply.denied = true }
            }
            Event::Ime(ImeEvent::Preedit(s)) => self.preedit = if edit && s != "\n" && s != "\r" { s } else { String::new() },
            Event::Ime(ImeEvent::Disabled) => self.preedit.clear(),
            Event::Key { key, pressed: true, modifiers: m, .. } => {
                let (cmd, ext) = (m.command && !m.alt, m.shift);
                if m.alt {
                    if m.command && matches!(key, Key::ArrowUp | Key::ArrowDown) {
                        self.add_caret(buf, grid, key == Key::ArrowUp);
                    }
                    return;
                }
                // sem Shift, a seta sai da seleção pela ponta dela
                let edge = |s: Sel, end: bool| (!ext && !cmd && !s.is_empty()).then(|| if end { s.range().end } else { s.range().start });
                // andar para dentro de um bloco dobrado passa por cima dele
                let over = |b: &Buffer, from: usize, to: usize| {
                    let (l, f) = (b.text().char_to_line(to), grid.folds.borrow());
                    if !f.hides(l) || f.hides(b.text().char_to_line(from)) {
                        return to;
                    }
                    let head = f.line(f.index(l));
                    if to < from {
                        return b.line_end(head);
                    }
                    let next = f.line(f.index(l) + 1);
                    if next < b.text().len_lines() { b.text().line_to_char(next) } else { to }
                };
                match key {
                    Key::Enter if look.nums.enters() => reply.enter = true,
                    Key::Home | Key::End if cmd && self.outer.is_some() => reply.ask = if key == Key::Home { Ask::Home } else { Ask::End },
                    Key::Enter | Key::Tab | Key::Backspace | Key::Delete if !edit => reply.denied = !cmd,
                    Key::Enter if !cmd => buf.new_line(),
                    Key::Tab if !cmd => buf.indent(ext),
                    Key::Backspace => buf.erase(false, cmd),
                    Key::Delete if !ext => buf.erase(true, cmd),
                    Key::A if cmd => buf.select(Sel { anchor: 0, head: buf.text().len_chars() }),
                    Key::Z if cmd && edit => {
                        if ext { buf.redo() } else { buf.undo() };
                        self.reveal = true;
                    }
                    Key::Y if cmd && edit => {
                        buf.redo();
                        self.reveal = true;
                    }
                    Key::ArrowLeft => Self::go(buf, ext, |b, _, s| edge(s, false).unwrap_or_else(|| over(b, s.head, if cmd { b.prev_word(s.head) } else { b.prev(s.head) }))),
                    Key::ArrowRight => Self::go(buf, ext, |b, _, s| edge(s, true).unwrap_or_else(|| over(b, s.head, if cmd { b.next_word(s.head) } else { b.next(s.head) }))),
                    Key::ArrowUp | Key::ArrowDown if cmd => {
                        let t = buf.text().clone();
                        self.scroll(grid, &t, if key == Key::ArrowUp { -1.0 } else { 1.0 });
                    }
                    Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown => {
                        let page = (rows.floor() as i64 - 1).max(1);
                        let d = match key {
                            Key::ArrowUp => -1,
                            Key::ArrowDown => 1,
                            Key::PageUp => -page,
                            _ => page,
                        };
                        let t = buf.text().clone();
                        let n = buf.others().len() + 1;
                        let x: Vec<usize> = if goal.len() == n {
                            goal
                        } else {
                            std::iter::once(&buf.sel).chain(buf.others()).map(|s| { let (_, r, line) = grid.place(&t, s.head); line.cell(&t, r, s.head, grid.w) }).collect()
                        };
                        if page == d.abs() {
                            self.scroll(grid, &t, d as f64);
                        }
                        Self::go(buf, ext, |_, i, s| {
                            let (l, r, _) = grid.place(&t, s.head);
                            let (nl, nr, left) = grid.step(&t, l, r, d);
                            if left == d.unsigned_abs() {
                                if d < 0 { 0 } else { t.len_chars() }
                            } else {
                                grid.line(&t, nl).at_cell(&t, nr, x[i] as f64, grid.w)
                            }
                        });
                        self.goal = x;
                    }
                    Key::Home if cmd => buf.move_to(0, ext),
                    Key::End if cmd => buf.move_to(buf.text().len_chars(), ext),
                    Key::Home => Self::go(buf, ext, |b, _, s| {
                        let (_, r, line) = grid.place(b.text(), s.head);
                        let row = line.row(r);
                        let ink = row.start + b.text().slice(row.clone()).chars().take_while(|c| matches!(c, ' ' | '\t')).count();
                        if r == 0 && s.head != ink { ink } else { row.start }
                    }),
                    Key::End => Self::go(buf, ext, |b, _, s| {
                        let (_, r, line) = grid.place(b.text(), s.head);
                        let row = line.row(r);
                        // numa faixa quebrada, o fim é antes do último caractere
                        if r + 1 < line.count() { b.prev(row.end) } else { row.end }
                    }),
                    _ => self.goal = goal,
                }
            }
            _ => self.goal = goal,
        }
    }

    /// Mais um cursor, na faixa de cima ou de baixo.
    fn add_caret(&mut self, buf: &mut Buffer, grid: &Grid, up: bool) {
        let t = buf.text().clone();
        let mut v = buf.sels();
        let from = if up { v[0] } else { v[v.len() - 1] };
        let (l, r, line) = grid.place(&t, from.head);
        // a coluna é a do cursor de onde tudo começou
        let first = if up { v[v.len() - 1] } else { v[0] };
        let (_, fr, fl) = grid.place(&t, first.head);
        let x = fl.cell(&t, fr, first.head, grid.w).max(line.cell(&t, r, from.head, grid.w));
        let (nl, nr, left) = grid.step(&t, l, r, if up { -1 } else { 1 });
        if left > 0 {
            return;
        }
        v.push(Sel::at(grid.line(&t, nl).at_cell(&t, nr, x as f64, grid.w)));
        let n = v.len() - 1;
        buf.set_sels(v, n);
    }

}

/// Barra de rolagem; devolve a posição pedida pelo mouse. `end` é o canto
/// reservado à outra barra.
#[allow(clippy::too_many_arguments)]
pub fn bar(ui: &mut Ui, grab: &mut f32, vertical: bool, rect: Rect, at: f64, max: f64, page: f64, end: f32, colors: (Color32, Color32)) -> Option<f64> {
    if max <= 0.0 {
        return None;
    }
    let track = if vertical {
        Rect::from_min_max(pos2(rect.right() - BAR, rect.top()), pos2(rect.right(), rect.bottom() - end))
    } else {
        Rect::from_min_max(pos2(rect.left(), rect.bottom() - BAR), pos2(rect.right() - BAR, rect.bottom()))
    };
    let (len, start) = if vertical { (track.height(), track.top()) } else { (track.width(), track.left()) };
    let size = ((page / (max + page)) as f32 * len).max(32.0).min(len);
    let r = ui.interact(track, ui.id().with(("barra", vertical)), Sense::click_and_drag()).on_hover_cursor(CursorIcon::Default);
    let mut head = start + (at.clamp(0.0, max) / max) as f32 * (len - size);
    let mut out = None;
    if let Some(m) = r.interact_pointer_pos().filter(|_| r.is_pointer_button_down_on()) {
        let m = if vertical { m.y } else { m.x };
        if ui.input(|i| i.pointer.any_pressed()) {
            *grab = if m >= head && m <= head + size { m - head } else { size / 2.0 };
        }
        head = (m - *grab).clamp(start, start + len - size);
        out = Some(((head - start) / (len - size).max(1.0)) as f64 * max);
    }
    let active = r.hovered() || r.is_pointer_button_down_on();
    let pad = if active { 3.0 } else { 5.0 };
    let thumb = if vertical {
        Rect::from_min_size(pos2(track.left(), head), Vec2::new(BAR, size)).shrink2(vec2(pad, 2.0))
    } else {
        Rect::from_min_size(pos2(head, track.top()), Vec2::new(size, BAR)).shrink2(vec2(2.0, pad))
    };
    ui.painter().rect_filled(thumb, 4.0, if active { colors.0 } else { colors.1 });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(c: char) -> usize {
        match c {
            '漢' | '字' => 2,
            '\u{301}' => 0,
            _ => 1,
        }
    }
    fn rows(s: &str, cols: usize) -> Vec<String> {
        let t = Rope::from_str(s);
        let l = Line::new(&t, 0, Some(cols), &w);
        (0..l.count()).map(|r| t.slice(l.row(r)).to_string()).collect()
    }

    #[test]
    fn wraps_by_word() {
        assert_eq!(rows("um dois três quatro\r\n", 8), ["um dois ", "três ", "quatro"]);
        assert_eq!(rows("abcdefghij kl", 4), ["abcd", "efgh", "ij ", "kl"]);
        assert_eq!(rows("ab      cd", 4), ["ab      ", "cd"]);
        assert_eq!(rows("漢字漢字", 5), ["漢字", "漢字"]);
        assert_eq!(rows("abce\u{301}f", 4), ["abce\u{301}", "f"]);
        assert_eq!(rows("", 4), [""]);
        assert_eq!(rows("x", 1), ["x"]);
    }

    #[test]
    fn cells_and_back() {
        let t = Rope::from_str("a\tb漢c\r\nação\n");
        let l = Line::new(&t, 0, None, &w);
        assert_eq!([0, 1, 2, 3, 4, 5].map(|p| l.cell(&t, 0, p, &w)), [0, 1, 4, 5, 7, 8]);
        for p in 0..=5 {
            assert_eq!(l.at_cell(&t, 0, l.cell(&t, 0, p, &w) as f64, &w), p);
        }
        assert_eq!(l.at_cell(&t, 0, 99.0, &w), 5);
        assert_eq!((line_len(&t, 1), line_len(&t, 2)), (4, 0));
    }

    #[test]
    fn stepping_matches_flat_list() {
        let t = Rope::from_str(&(0..40).map(|i| "palavra ".repeat(i % 7) + "\n").collect::<String>());
        let g = Grid { wrap: Some(20), w: &w, folds: Default::default(), beside: None };
        let flat: Vec<(usize, usize)> = (0..t.len_lines()).flat_map(|l| (0..g.count(&t, l)).map(move |r| (l, r))).collect();
        for (i, a) in flat.iter().enumerate() {
            for d in [-200i64, -9, -1, 0, 1, 5, 200] {
                let want = (i as i64 + d).clamp(0, flat.len() as i64 - 1);
                let s = g.step(&t, a.0, a.1, d);
                assert_eq!((s.0, s.1), flat[want as usize]);
                assert_eq!(s.2, (i as i64 + d - want).unsigned_abs());
            }
        }
        // cada posição pertence à faixa que a contém
        for p in 0..t.len_chars() {
            let (_, r, line) = g.place(&t, p);
            assert!(line.row(r).start <= p);
        }
    }

    #[test]
    fn giant_line_is_cut_without_walking() {
        let t = Rope::from_str(&"0123456789".repeat(1_000_000));
        let l = Line::new(&t, 0, Some(100), &w);
        assert_eq!(l.count(), 100_000);
        assert_eq!(l.row_of(5_000_050), 50_000);
        assert_eq!(l.cell(&t, 50_000, 5_000_050, &w), 50);
        assert_eq!(l.at_cell(&t, 99_999, 500.0, &w), 10_000_000);
    }

    /// Janela de mentira: manda eventos para a área de edição, sem tela.
    struct Rig {
        ctx: egui::Context,
        view: View,
        buf: Buffer,
        look: Look,
        time: f64,
        alt: bool,
    }

    impl Rig {
        fn new(s: &str) -> Rig {
            let c = Color32::GRAY;
            let look = Look { text: c, muted: c, thumb: c, sel: c, hit: c, current: c, caret: c, pair: c, code: None, size: 14.0, nums: Nums::Own, wrap: true, numbers: true, read_only: false, active: true, marks: None, spell: None };
            let mut r = Rig { ctx: egui::Context::default(), view: View::default(), buf: Buffer::new(Rope::from_str(s)), look, time: 0.0, alt: false };
            r.run(vec![]);
            r.run(vec![]);
            r
        }
        fn run(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0))), time: Some(self.time), modifiers: egui::Modifiers { alt: self.alt, ..Default::default() }, events, ..Default::default() };
            let ctx = self.ctx.clone();
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                    self.view.show(ui, &mut self.buf, &[], &self.look);
                });
            });
        }
        fn mouse(&mut self, p: Pos2, down: Option<bool>) {
            let mut v = vec![Event::PointerMoved(p)];
            if let Some(pressed) = down {
                v.push(Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            }
            self.run(v);
        }
        fn drag(&mut self, a: Pos2, b: Pos2) {
            self.mouse(a, None);
            self.mouse(a, Some(true));
            for i in 1..=10 {
                self.mouse(a + (b - a) * (i as f32 / 10.0), None);
            }
            self.mouse(b, Some(false));
        }
    }

    #[test]
    fn scroll_bar_never_selects() {
        let text: String = (0..500).map(|i| format!("linha {i}\n")).collect();
        let mut r = Rig::new(&text);
        r.buf.select(Sel { anchor: 3, head: 7 });
        // pela alça, pelo trilho e saindo da barra para dentro do texto
        for (a, b) in [(pos2(593.0, 10.0), pos2(593.0, 200.0)), (pos2(593.0, 380.0), pos2(300.0, 100.0)), (pos2(593.0, 200.0), pos2(20.0, 300.0))] {
            let top = r.view.top;
            r.drag(a, b);
            assert_ne!(r.view.top, top, "a barra rola");
            assert_eq!((r.buf.sel.anchor, r.buf.sel.head), (3, 7), "e não mexe na seleção");
        }
        // a barra de baixo também
        r.look.wrap = false;
        r.view.widest = 4000;
        r.run(vec![]);
        r.drag(pos2(40.0, 393.0), pos2(300.0, 200.0));
        assert!(r.view.col > 0.0);
        assert_eq!((r.buf.sel.anchor, r.buf.sel.head), (3, 7));
    }

    #[test]
    fn mouse_selects_text_and_whole_lines() {
        let mut r = Rig::new("abc def\nsegunda\nterceira\n");
        // o número da linha seleciona linhas inteiras
        r.drag(pos2(5.0, 5.0), pos2(5.0, 28.0));
        assert_eq!(r.buf.sel.range(), 0..16);
        r.drag(pos2(200.0, 5.0), pos2(200.0, 28.0));
        assert_eq!(r.buf.sel.range(), 7..15);
        // clique tão rápido que aperta e solta no mesmo quadro
        let p = pos2(5.0, 28.0);
        let b = |pressed| Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        r.run(vec![Event::PointerMoved(p), b(true), b(false)]);
        assert_eq!(r.buf.sel.range(), 8..16);
    }

    fn press(key: Key, modifiers: egui::Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }
    fn code(id: &str, text: &str) -> Rig {
        let mut r = Rig::new(text);
        r.view.hl = Highlighter::new(crate::lang::by_id(id).unwrap());
        r.run(vec![]);
        r
    }

    #[test]
    fn folding_by_click_keys_and_reveal() {
        const ALT: egui::Modifiers = egui::Modifiers::NONE;
        for wrap in [true, false] {
            let mut r = code("rust", "fn a() {\n    x;\n    y;\n}\nfn b() {\n    z;\n}\nfim\n");
            r.look.wrap = wrap;
            r.run(vec![]);
            let row = r.view.line_h;
            // a seta fica logo antes do texto
            let x = r.view.margin - 10.0;
            let click = |r: &mut Rig, p: Pos2| {
                r.mouse(p, None);
                r.mouse(p, Some(true));
                r.mouse(p, Some(false));
                r.run(vec![]);
                r.time += 1.0;
            };
            click(&mut r, pos2(x, 5.0));
            assert!(r.view.folds.borrow().folded(0), "wrap {wrap}");
            assert!(r.buf.sel.is_empty(), "clicar na seta não seleciona a linha");
            // a segunda linha da tela agora é "fn b"
            click(&mut r, pos2(300.0, row * 1.5));
            assert_eq!(r.buf.text().char_to_line(r.buf.sel.head), 4);
            // seta para cima pula o que está dobrado; para a esquerda também
            r.run(vec![press(Key::ArrowUp, ALT)]);
            assert_eq!(r.buf.text().char_to_line(r.buf.sel.head), 0);
            assert!(r.view.folds.borrow().folded(0));
            r.run(vec![press(Key::End, ALT), press(Key::ArrowRight, ALT)]);
            assert_eq!(r.buf.text().char_to_line(r.buf.sel.head), 4);
            r.run(vec![press(Key::ArrowLeft, ALT)]);
            assert_eq!(r.buf.sel.head, 8);
            assert!(r.view.folds.borrow().folded(0));
            // digitar na linha que ficou à vista não abre
            r.run(vec![Event::Text(" ".into())]);
            assert!(r.view.folds.borrow().folded(0));
            r.buf.undo();
            // ir para dentro abre
            r.buf.select(Sel::at(12));
            r.view.reveal = true;
            r.run(vec![]);
            assert!(!r.view.folds.borrow().folded(0));
            // dobrar com o cursor dentro leva o cursor para a linha à vista
            r.view.fold_here(&mut r.buf, true);
            r.run(vec![]);
            assert_eq!(r.buf.sel.head, 8);
            r.view.fold_all(&mut r.buf, true);
            r.run(vec![]);
            assert_eq!(r.view.folds.borrow().visible(9), 4);
            // o "⋯" abre
            let p = r.view.pills[0].0.center();
            click(&mut r, p);
            assert!(!r.view.folds.borrow().folded(0) && r.view.folds.borrow().folded(4));
            // o número de uma linha dobrada seleciona o bloco inteiro
            r.view.fold_all(&mut r.buf, true);
            r.run(vec![]);
            click(&mut r, pos2(3.0, 5.0));
            assert_eq!(r.buf.sel.range(), 0..r.buf.text().line_to_char(4));
            assert!(r.view.folds.borrow().folded(0));
            r.run(vec![press(Key::Backspace, ALT)]);
            assert_eq!(r.buf.text().line(0).to_string(), "fn b() {\n");
            // as dobras das outras linhas acompanham
            assert!(r.view.folds.borrow().folded(0) && !r.view.folds.borrow().folded(4));
        }
    }

    #[test]
    fn column_and_extra_carets() {
        let mut r = Rig::new("abcdef\nab\nabcdef\nabcdef\n");
        let row = r.view.line_h;
        let left = r.view.margin;
        let cw = r.view.cell_w;
        let at = |l: usize, c: usize| pos2(left + c as f32 * cw + 1.0, (l as f32 + 0.5) * row);
        r.alt = true;
        r.drag(at(0, 3), at(2, 5));
        assert_eq!(r.buf.sels().iter().map(|s| s.range()).collect::<Vec<_>>(), [3..5, 13..15], "a linha curta fica de fora");
        r.alt = false;
        r.run(vec![Event::Text("X".into())]);
        assert_eq!(r.buf.text().to_string(), "abcXf\nab\nabcXf\nabcdef\n");
        r.run(vec![press(Key::ArrowDown, egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::COMMAND)]);
        assert_eq!(r.buf.sels().len(), 3);
        r.run(vec![press(Key::Escape, Default::default())]);
        assert_eq!(r.buf.sels().len(), 1);
        // para cima e para baixo voltam à coluna de antes, por cursor
        r.buf.set_sels(vec![Sel::at(4), Sel::at(13)], 0);
        r.run(vec![press(Key::ArrowDown, Default::default())]);
        r.run(vec![press(Key::ArrowUp, Default::default())]);
        assert_eq!(r.buf.sels(), [Sel::at(4), Sel::at(13)]);
        // Alt+clique põe e tira
        r.buf.select(Sel::at(0));
        r.alt = true;
        r.drag(at(2, 2), at(2, 2));
        assert_eq!(r.buf.sels().len(), 2);
        r.time += 1.0;
        r.drag(at(2, 2), at(2, 2));
        assert_eq!(r.buf.sels(), [Sel::at(0)]);
    }

    /// Muitos quadros com dobras, edições e rolagem ao acaso: nunca entra em
    /// pânico e a tela nunca começa numa linha escondida.
    #[test]
    fn random_use_with_folds() {
        let src: String = (0..60).map(|i| format!("fn f{i}() {{\n    if a {{\n        b(\"é\");\n    }}\n}}\n")).collect();
        let mut x = 88172645463325252u64;
        let mut n = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for wrap in [true, false] {
            let mut r = code("rust", &src);
            r.look.wrap = wrap;
            for _ in 0..1500 {
                let k = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::PageDown, Key::PageUp, Key::Home, Key::End, Key::Backspace, Key::Delete, Key::Enter, Key::Tab, Key::Z][n(13)];
                let m = egui::Modifiers { shift: n(4) == 0, command: n(6) == 0, ctrl: false, alt: false, mac_cmd: false };
                match n(8) {
                    0 => {
                        let v = n(3) > 0;
                        r.view.fold_all(&mut r.buf, v)
                    }
                    1 => r.view.fold_here(&mut r.buf, true),
                    2 => {
                        let (a, b) = (pos2(n(600) as f32, n(400) as f32), pos2(n(600) as f32, n(400) as f32));
                        r.alt = n(3) == 0;
                        r.drag(a, b);
                        r.alt = false;
                    }
                    3 => r.run(vec![Event::Text(["{", "}", "x", "\""][n(4)].into())]),
                    _ => r.run(vec![press(k, m)]),
                }
                r.run(vec![]);
                assert!(!r.view.folds.borrow().hides(r.view.top));
                assert!(r.view.top < r.buf.text().len_lines());
            }
        }
    }
}
