//! Área de edição: desenha só as linhas (e, em linhas gigantes, só as colunas)
//! que aparecem. Tudo é medido em células, como num terminal: cada caractere
//! ocupa 0, 1 ou 2 células, então cursor, seleção e quebra não dependem de
//! diagramar o texto inteiro. A rolagem é própria e em f64: o `ScrollArea` do
//! egui usa f32 e perde precisão com milhões de linhas.

use crate::buffer::Buffer;
use egui::{pos2, vec2, Align2, Color32, CursorIcon, Event, EventFilter, FontId, ImeEvent, Key, Painter, Pos2, Rect, Sense, Ui, Vec2};
use ropey::Rope;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

const TAB: usize = 4;
const BAR: f32 = 14.0;
/// Linha maior que isto é tratada em trechos: uma célula por caractere.
const GIANT: usize = 4096;

pub struct Look {
    pub text: Color32,
    pub muted: Color32,
    pub thumb: Color32,
    pub sel: Color32,
    pub hit: Color32,
    pub current: Color32,
    pub caret: Color32,
    pub size: f32,
    pub wrap: bool,
    pub numbers: bool,
    pub read_only: bool,
    /// Sem diálogo por cima: pode receber o teclado.
    pub active: bool,
}

#[derive(Default)]
pub struct Reply {
    /// Tentou mudar um texto só de leitura.
    pub denied: bool,
    pub zoom: f32,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Drag {
    #[default]
    None,
    Char,
    Word(usize, usize),
    Line(usize, usize),
}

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
    goal: Option<usize>,
    drag: Drag,
    active_at: f64,
    pressed: Option<(f64, Pos2)>,
    preedit: String,
    pub reveal: bool,
    cells: Cells,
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
        Line { start: text.line_to_char(l), len, giant, rows }
    }
    pub fn count(&self) -> usize {
        match &self.rows {
            Rows::List(v) => v.len(),
            Rows::Every(n) => self.len.div_ceil(*n).max(1),
        }
    }
    /// Caracteres da faixa, contados do começo do texto.
    pub fn row(&self, r: usize) -> Range<usize> {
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
            Rows::Every(n) => (p / n).min(self.count() - 1),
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
        if p == row.end && r + 1 < self.count() { p - 1 } else { p }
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
    let mut range = line.row(r);
    let mut x = 0;
    if line.giant {
        range = (range.start + from).min(range.end)..(range.start + from + count).min(range.end);
        x = from;
    }
    let y = at.y + row_h / 2.0;
    let put = |s: &str, x: usize| {
        p.text(pos2(at.x + (x as f32 - from as f32) * cw, y), Align2::LEFT_CENTER, s, font.clone(), color);
    };
    // sequências comuns saem juntas; o resto, cada caractere na sua célula
    let (mut run, mut run_x) = (String::new(), 0);
    for c in text.slice(range).chars() {
        let n = line.width(c, x, w);
        let seen = x + n > from && x < from + count;
        let plain = n == 1 && !c.is_control() && c != '\u{ad}' && (c.is_ascii() || matches!(c, '\u{a0}'..='\u{24f}'));
        if plain && seen {
            if run.is_empty() {
                run_x = x;
            }
            run.push(c);
        } else {
            if !run.is_empty() {
                put(&run, run_x);
                run.clear();
            }
            if seen && !c.is_whitespace() {
                let mut b = [0; 4];
                put(if c.is_control() { "·" } else { c.encode_utf8(&mut b) }, x - (n == 0 && x > 0) as usize);
            }
        }
        x += n;
        if x >= from + count {
            break;
        }
    }
    if !run.trim_end().is_empty() {
        put(run.trim_end(), run_x);
    }
}

struct Grid<'a> {
    wrap: Option<usize>,
    w: Width<'a>,
}

impl Grid<'_> {
    fn line(&self, t: &Rope, l: usize) -> Line {
        Line::new(t, l, self.wrap, self.w)
    }
    fn count(&self, t: &Rope, l: usize) -> usize {
        if self.wrap.is_none() { 1 } else { self.line(t, l).count() }
    }
    /// Anda `d` faixas; devolve também quantas não couberam no texto.
    fn step(&self, t: &Rope, mut l: usize, mut r: usize, d: i64) -> (usize, usize, u64) {
        let last = t.len_lines() - 1;
        let mut left = d.unsigned_abs();
        if self.wrap.is_none() {
            let n = if d < 0 { l.saturating_sub(left as usize) } else { l.saturating_add(left as usize).min(last) };
            return (n, 0, left - n.abs_diff(l) as u64);
        }
        if d < 0 {
            while left > r as u64 {
                if l == 0 {
                    return (0, 0, left - r as u64);
                }
                left -= r as u64 + 1;
                l -= 1;
                r = self.count(t, l) - 1;
            }
            (l, r - left as usize, 0)
        } else {
            loop {
                let room = (self.count(t, l) - 1).saturating_sub(r) as u64;
                if left <= room {
                    return (l, r + left as usize, 0);
                }
                if l == last {
                    return (l, r + room as usize, left - room);
                }
                left -= room + 1;
                l += 1;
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
    pub fn show(&mut self, ui: &mut Ui, buf: &mut Buffer, hits: &[Range<usize>], look: &Look) -> Reply {
        let mut reply = Reply::default();
        let ctx = ui.ctx().clone();
        let font = FontId::monospace(look.size);
        let (cw, row_h) = ui.fonts_mut(|f| (f.glyph_width(&font, '0'), (f.row_height(&font) * 1.2).round()));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size().max(vec2(40.0, 40.0)), Sense::click_and_drag());
        let gutter = if look.numbers { (((buf.text().len_lines().ilog10() + 1).max(3)) as f32 + 2.5) * cw } else { 10.0 };
        let area = Rect::from_min_max(pos2(rect.left() + gutter, rect.top()), pos2(rect.right() - BAR, rect.bottom() - if look.wrap { 0.0 } else { BAR }));
        let rows = (area.height() / row_h).max(1.0) as f64;
        let cols = (area.width() / cw).max(4.0) as f64;
        // tira a tabela de larguras do `self` para poder mudar o resto
        let cells = std::mem::take(&mut self.cells);
        let w = |c: char| cells.of(&ctx, &font, c);
        let grid = Grid { wrap: look.wrap.then_some(cols as usize), w: &w };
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
                let (sel, rev) = (buf.sel, buf.rev());
                self.event(&ctx, e, buf, &grid, rows, look, &mut reply);
                if buf.sel != sel || buf.rev() != rev {
                    self.reveal = true;
                    self.active_at = now;
                }
            }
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
        let (press, shift, pointer) = ctx.input(|i| (i.pointer.primary_pressed(), i.modifiers.shift, i.pointer.interact_pos()));
        if let Some(p) = pointer.filter(|_| resp.contains_pointer()) {
            let in_text = p.x >= area.left() - 4.0 && p.x < area.right();
            if in_text {
                ctx.set_cursor_icon(CursorIcon::Text);
            }
            if press {
                let q = at(self, p, buf);
                let l = text.char_to_line(q);
                let whole = (text.line_to_char(l), text.line_to_char((l + 1).min(text.len_lines())));
                if !in_text || resp.triple_clicked() {
                    self.drag = Drag::Line(whole.0, whole.1);
                } else {
                    self.drag = Drag::Char;
                    buf.move_to(q, shift);
                }
                self.goal = None;
                self.active_at = now;
            }
            if ctx.input(|i| i.pointer.secondary_pressed()) {
                let q = at(self, p, buf);
                if !buf.sel.range().contains(&q) {
                    buf.move_to(q, false);
                }
            }
            if resp.double_clicked() && in_text {
                let r = buf.word_at(at(self, p, buf));
                (buf.sel.anchor, buf.sel.head) = (r.start, r.end);
            }
            if resp.triple_clicked() && in_text {
                let l = text.char_to_line(at(self, p, buf));
                (buf.sel.anchor, buf.sel.head) = (text.line_to_char(l), text.line_to_char((l + 1).min(text.len_lines())));
            }
            // segundo toque seguido, ainda apertado: arrastar estende por palavras
            if press && in_text {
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
            if resp.dragged() || matches!(self.drag, Drag::Line(..)) {
                let q = at(self, p, buf);
                let (a, b) = match self.drag {
                    Drag::Word(a, b) => {
                        let r = buf.word_at(q);
                        if q < a { (b, r.start) } else { (a, r.end.max(b)) }
                    }
                    Drag::Line(a, b) => {
                        let l = text.char_to_line(q);
                        if q < a { (b, text.line_to_char(l)) } else { (a, text.line_to_char((l + 1).min(text.len_lines())).max(b)) }
                    }
                    _ => (buf.sel.anchor, q),
                };
                (buf.sel.anchor, buf.sel.head) = (a, b);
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
        if self.top >= lines {
            (self.top, self.sub) = (lines - 1, 0.0);
        }
        let n = rows.floor() as i64;
        let max = {
            let (l, r, left) = grid.step(&text, lines - 1, grid.count(&text, lines - 1) - 1, -n);
            if left > 0 { (0, 0.0) } else { (l, r as f64 + 1.0 - rows.fract()) }
        };
        let (cl, cr, caret_line) = grid.place(&text, buf.sel.head);
        let cx = caret_line.cell(&text, cr, buf.sel.head, &w);
        if std::mem::take(&mut self.reveal) {
            let first = (self.top, self.sub.ceil() as usize);
            let end = grid.step(&text, self.top, self.sub.floor() as usize, n - 1);
            if (cl, cr) < first || (cl, cr) > (end.0, end.1) {
                let far = cl.abs_diff(self.top) > 3 * n as usize;
                let back = if far { n / 2 } else if (cl, cr) < first { 0 } else { n - 1 };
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
        let part = |(l, s): (usize, f64)| if l >= lines { lines as f64 } else { l as f64 + s / grid.count(&text, l) as f64 };
        let max_v = part(max);
        if let Some(v) = self.bar(ui, true, rect, part((self.top, self.sub)), max_v, lines as f64 - max_v, look) {
            self.top = (v.floor() as usize).min(lines - 1);
            self.sub = v.fract() * grid.count(&text, self.top) as f64;
        }
        if (self.top, self.sub) > max {
            (self.top, self.sub) = max;
            self.scroll(&grid, &text, 0.0);
        }
        let max_col = if look.wrap { 0.0 } else { (self.widest as f64 + 4.0 - cols).max(0.0) };
        if let Some(v) = self.bar(ui, false, rect, self.col, max_col, cols, look) {
            self.col = v;
        }
        self.col = self.col.clamp(0.0, max_col);

        // ---- desenho
        let p = ui.painter_at(rect);
        let tp = p.with_clip_rect(Rect::from_min_max(pos2(area.left() - 2.0, area.top()), area.max));
        let (from, frac) = (self.col.floor() as usize, self.col.fract() as f32);
        let x_of = |c: usize| area.left() + (c as f32 - from as f32 - frac) * cw;
        let sel = buf.sel.range();
        let mut y = area.top() - self.sub.fract() as f32 * row_h;
        let (mut l, mut r) = (self.top, self.sub.floor() as usize);
        let mut caret = None;
        while l < lines && y < area.bottom() {
            let line = grid.line(&text, l);
            while r < line.count() && y < area.bottom() {
                let row = line.row(r);
                let last = r + 1 == line.count();
                if l == cl && buf.sel.is_empty() {
                    p.rect_filled(Rect::from_min_max(pos2(rect.left(), y), pos2(area.right(), y + row_h)), 0.0, look.current);
                }
                if look.numbers && r == 0 {
                    let c = if l == cl { look.text } else { look.muted };
                    p.text(pos2(area.left() - 1.5 * cw, y + row_h / 2.0), Align2::RIGHT_CENTER, l + 1, font.clone(), c);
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
                if !sel.is_empty() && sel.start <= row.end && sel.end > row.start {
                    let eol = last && sel.end > row.end;
                    if sel.start < row.end || eol {
                        mark(sel.start.max(row.start), sel.end.min(row.end), eol, look.sel);
                    }
                }
                paint_row(&tp, &text, &line, r, from, cols as usize + 2, pos2(x_of(from), y), cw, row_h, &font, look.text, &w);
                if !look.wrap {
                    self.widest = self.widest.max(if line.giant { line.len } else { line.cell(&text, r, row.end, &w) });
                }
                if (l, r) == (cl, cr) {
                    caret = Some(pos2(x_of(cx).min(area.right() - 1.0), y));
                }
                y += row_h;
                r += 1;
            }
            l += 1;
            r = 0;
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
        self.menu(&resp, buf, look);
        self.cells = cells;
        reply
    }

    fn menu(&mut self, resp: &egui::Response, buf: &mut Buffer, look: &Look) {
        resp.context_menu(|ui| {
            use filume_ui::{icons, widgets::menu_item_enabled as item};
            let (some, edit) = (!buf.sel.is_empty(), !look.read_only);
            if item(ui, icons::CUT, "Recortar", some && edit).clicked() {
                ui.ctx().copy_text(buf.selected());
                buf.replace(buf.sel.range(), "", crate::buffer::Kind::Other);
                ui.close();
            }
            if item(ui, icons::COPY, "Copiar", some).clicked() {
                ui.ctx().copy_text(buf.selected());
                ui.close();
            }
            if item(ui, icons::CLIPBOARD_TEXT, "Colar", edit).clicked() {
                resp.request_focus();
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                ui.close();
            }
            if item(ui, icons::SELECT_ALL, "Selecionar tudo", true).clicked() {
                buf.sel = crate::buffer::Sel { anchor: 0, head: buf.text().len_chars() };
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
        use crate::buffer::{Kind, Sel};
        let edit = !look.read_only;
        let goal = self.goal.take();
        match e {
            Event::Copy | Event::Cut if !buf.sel.is_empty() => {
                ctx.copy_text(buf.selected());
                if e == Event::Cut {
                    if edit { buf.replace(buf.sel.range(), "", Kind::Other) } else { reply.denied = true }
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
                    return;
                }
                let sel = buf.sel.range();
                match key {
                    Key::Enter | Key::Tab | Key::Backspace | Key::Delete if !edit => reply.denied = !cmd,
                    Key::Enter if !cmd => buf.new_line(),
                    Key::Tab if !cmd => buf.indent(ext),
                    Key::Backspace => buf.erase(false, cmd),
                    Key::Delete if !ext => buf.erase(true, cmd),
                    Key::A if cmd => buf.sel = Sel { anchor: 0, head: buf.text().len_chars() },
                    Key::Z if cmd && edit => {
                        if ext { buf.redo() } else { buf.undo() };
                        self.reveal = true;
                    }
                    Key::Y if cmd && edit => {
                        buf.redo();
                        self.reveal = true;
                    }
                    Key::ArrowLeft => {
                        let to = if cmd { buf.prev_word(buf.sel.head) } else if !ext && !sel.is_empty() { sel.start } else { buf.prev(buf.sel.head) };
                        buf.move_to(to, ext);
                    }
                    Key::ArrowRight => {
                        let to = if cmd { buf.next_word(buf.sel.head) } else if !ext && !sel.is_empty() { sel.end } else { buf.next(buf.sel.head) };
                        buf.move_to(to, ext);
                    }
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
                        let (l, r, line) = grid.place(&t, buf.sel.head);
                        let x = goal.unwrap_or_else(|| line.cell(&t, r, buf.sel.head, grid.w));
                        let (nl, nr, left) = grid.step(&t, l, r, d);
                        let to = if left == d.unsigned_abs() {
                            if d < 0 { 0 } else { t.len_chars() }
                        } else {
                            grid.line(&t, nl).at_cell(&t, nr, x as f64, grid.w)
                        };
                        if page == d.abs() {
                            self.scroll(grid, &t, d as f64);
                        }
                        buf.move_to(to, ext);
                        self.goal = Some(x);
                    }
                    Key::Home if cmd => buf.move_to(0, ext),
                    Key::End if cmd => buf.move_to(buf.text().len_chars(), ext),
                    Key::Home => {
                        let (_, r, line) = grid.place(buf.text(), buf.sel.head);
                        let row = line.row(r);
                        let ink = row.start + buf.text().slice(row.clone()).chars().take_while(|c| matches!(c, ' ' | '\t')).count();
                        buf.move_to(if r == 0 && buf.sel.head != ink { ink } else { row.start }, ext);
                    }
                    Key::End => {
                        let (_, r, line) = grid.place(buf.text(), buf.sel.head);
                        let row = line.row(r);
                        // numa faixa quebrada, o fim é antes do último caractere
                        let to = if r + 1 < line.count() { buf.prev(row.end) } else { row.end };
                        buf.move_to(to, ext);
                    }
                    _ => self.goal = goal,
                }
            }
            _ => self.goal = goal,
        }
    }

    /// Barra de rolagem; devolve a posição pedida pelo mouse.
    #[allow(clippy::too_many_arguments)]
    fn bar(&mut self, ui: &mut Ui, vertical: bool, rect: Rect, at: f64, max: f64, page: f64, look: &Look) -> Option<f64> {
        if max <= 0.0 {
            return None;
        }
        let end = if look.wrap { 0.0 } else { BAR };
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
                self.grab = if m >= head && m <= head + size { m - head } else { size / 2.0 };
            }
            head = (m - self.grab).clamp(start, start + len - size);
            out = Some(((head - start) / (len - size).max(1.0)) as f64 * max);
        }
        let active = r.hovered() || r.is_pointer_button_down_on();
        let pad = if active { 3.0 } else { 5.0 };
        let thumb = if vertical {
            Rect::from_min_size(pos2(track.left(), head), Vec2::new(BAR, size)).shrink2(vec2(pad, 2.0))
        } else {
            Rect::from_min_size(pos2(head, track.top()), Vec2::new(size, BAR)).shrink2(vec2(2.0, pad))
        };
        ui.painter().rect_filled(thumb, 4.0, if active { look.muted } else { look.thumb });
        out
    }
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
        let g = Grid { wrap: Some(20), w: &w };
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
}
