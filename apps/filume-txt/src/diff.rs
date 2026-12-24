//! Comparar dois textos lado a lado. Cada lado vira um texto só de leitura em
//! que as linhas que se correspondem ficam na mesma altura: onde falta uma
//! linha entra uma vazia, sem número. Assim a tela é a mesma do editor.

use crate::buffer::{Buffer, Eol, Sel};
use crate::doc::Loader;
use crate::hl::{self, Highlighter};
use crate::lang;
use crate::view::{Look, Marks, Nums, Reply, View, GAP};
use egui::{pos2, vec2, Align, Color32, Layout, Rect, RichText, Sense, Ui};
use filume_ui::{icons, theme, theme::font, theme::font_semibold, widgets};
use imara_diff::{Algorithm, Diff, InternedInput};
use ropey::Rope;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Maior texto comparado, de cada lado.
pub const MAX: usize = 64 << 20;
/// Linhas iguais deixadas em volta de uma diferença.
const AROUND: usize = 3;

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Opts {
    pub space: bool,
    pub case: bool,
    /// Esconder os trechos iguais.
    pub only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Same,
    Changed,
    Removed,
    Added,
    /// Aqui falta a linha que existe do outro lado.
    Gap,
    /// "120 linhas iguais".
    Skip,
}
pub const KINDS: usize = Kind::Skip as usize + 1;

/// Um lado, pronto para a tela.
#[derive(Default)]
pub struct Pad {
    pub text: Rope,
    pub nums: Arc<Vec<u64>>,
    pub kinds: Arc<Vec<Kind>>,
    /// Pedaços diferentes dentro das linhas mudadas, em bytes de `text`.
    pub words: Arc<Vec<Range<usize>>>,
}

#[derive(Default)]
pub struct Out {
    pub sides: [Pad; 2],
    /// Diferenças, em linhas da tela.
    pub hunks: Vec<Range<usize>>,
    pub changed: usize,
    pub removed: usize,
    pub added: usize,
    pub lines: u64,
    /// Só o fim de linha (Windows, Unix) é diferente.
    pub eol: bool,
}

/// Linhas contadas como o editor conta.
fn lines(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut v, mut a, mut i) = (vec![], 0, 0);
    while i < b.len() {
        if b[i] == b'\n' || b[i] == b'\r' {
            v.push(&s[a..i]);
            i += if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
            a = i;
        } else {
            i += 1;
        }
    }
    v.push(&s[a..]);
    v
}

fn key<'a>(s: &'a str, o: &Opts) -> Cow<'a, str> {
    let mut k = Cow::Borrowed(s);
    if o.space {
        k = Cow::Owned(k.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    if o.case {
        k = Cow::Owned(k.to_lowercase());
    }
    k
}

fn compare<'a>(a: impl Iterator<Item = &'a str>, b: impl Iterator<Item = &'a str>, by_line: bool) -> Vec<(Range<usize>, Range<usize>)> {
    let mut input = InternedInput::<&str>::default();
    input.update_before(a);
    input.update_after(b);
    let mut d = Diff::compute(if by_line { Algorithm::Histogram } else { Algorithm::Myers }, &input);
    if by_line { d.postprocess_lines(&input) } else { d.postprocess_no_heuristic(&input) }
    d.hunks().map(|h| (h.before.start as usize..h.before.end as usize, h.after.start as usize..h.after.end as usize)).collect()
}

/// Quanto duas linhas têm em comum, de 0 a 1.
fn alike(a: &HashMap<&str, usize>, b: &HashMap<&str, usize>) -> f32 {
    let size = |m: &HashMap<&str, usize>| m.iter().map(|(w, n)| w.len() * n).sum::<usize>();
    let common: usize = a.iter().map(|(w, n)| w.len() * n.min(b.get(w).unwrap_or(&0))).sum();
    let total = size(a) + size(b);
    if total == 0 { 1.0 } else { 2.0 * common as f32 / total as f32 }
}

fn bag(s: &str) -> HashMap<&str, usize> {
    let mut m = HashMap::new();
    for w in s.split_word_bounds().filter(|w| !w.trim().is_empty()).take(400) {
        *m.entry(w).or_default() += 1;
    }
    m
}

/// Quais linhas trocadas são versões uma da outra, na ordem.
fn partners(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    const LEAST: f32 = 0.4;
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return vec![];
    }
    if n * m > 40_000 {
        // trechos enormes: uma a uma, se a quantidade é a mesma
        return if n == m { (0..n).map(|i| (i, i)).collect() } else { vec![] };
    }
    let (x, y): (Vec<_>, Vec<_>) = (a.iter().map(|s| bag(s)).collect(), b.iter().map(|s| bag(s)).collect());
    let mut best = vec![vec![0f32; m + 1]; n + 1];
    let like: Vec<Vec<f32>> = x.iter().map(|p| y.iter().map(|q| Some(alike(p, q)).filter(|v| *v >= LEAST).unwrap_or(0.0)).collect()).collect();
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            best[i][j] = best[i + 1][j].max(best[i][j + 1]).max(best[i + 1][j + 1] + like[i][j]);
        }
    }
    let (mut i, mut j, mut v) = (0, 0, vec![]);
    while i < n && j < m {
        if like[i][j] > 0.0 && best[i][j] == best[i + 1][j + 1] + like[i][j] {
            v.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    v
}

/// Pedaços diferentes entre duas versões da mesma linha.
fn inside(a: &str, b: &str, o: &Opts) -> [Vec<Range<usize>>; 2] {
    if a.len().max(b.len()) > 50_000 {
        // linha gigante: do primeiro ao último caractere diferente
        let head = a.char_indices().zip(b.chars()).find(|((_, x), y)| x != y).map_or(a.len().min(b.len()), |x| x.0 .0);
        let tail: usize = a[head..].chars().rev().zip(b[head..].chars().rev()).take_while(|(x, y)| x == y).map(|x| x.0.len_utf8()).sum();
        return [a, b].map(|s| if s.len() - tail > head { vec![head..s.len() - tail] } else { vec![] });
    }
    let parts = |s: &'_ str| -> Vec<Range<usize>> { s.split_word_bound_indices().map(|(i, w)| i..i + w.len()).collect() };
    let (x, y) = (parts(a), parts(b));
    let keys = |s: &str, v: &[Range<usize>]| -> Vec<String> { v.iter().map(|r| if o.space && s[r.clone()].trim().is_empty() { " ".into() } else if o.case { s[r.clone()].to_lowercase() } else { s[r.clone()].to_string() }).collect() };
    let (kx, ky) = (keys(a, &x), keys(b, &y));
    let mut out = [vec![], vec![]];
    for (p, q) in compare(kx.iter().map(|s| s.as_str()), ky.iter().map(|s| s.as_str()), false) {
        for (k, (s, v, r)) in [(a, &x, p), (b, &y, q)].into_iter().enumerate() {
            if r.is_empty() {
                continue;
            }
            let r = v[r.start].start..v[r.end - 1].end;
            if o.space && s[r.clone()].trim().is_empty() {
                continue;
            }
            // "um dois" trocado por "três quatro" é uma mudança só
            match out[k].last_mut().filter(|l: &&mut Range<usize>| s[l.end..r.start].trim().is_empty()) {
                Some(l) => l.end = r.end,
                None => out[k].push(r),
            }
        }
    }
    out
}

struct Build {
    text: String,
    nums: Vec<u64>,
    kinds: Vec<Kind>,
    words: Vec<Range<usize>>,
}

impl Build {
    fn row(&mut self, s: &str, n: Option<usize>, k: Kind) {
        if !self.nums.is_empty() {
            self.text.push('\n');
        }
        self.text += s;
        self.nums.push(n.map_or(GAP, |n| n as u64));
        self.kinds.push(k);
    }
}

pub fn run(a: &str, b: &str, o: &Opts) -> Out {
    let (x, y) = (lines(a), lines(b));
    let (kx, ky): (Vec<_>, Vec<_>) = (x.iter().map(|s| key(s, o)).collect(), y.iter().map(|s| key(s, o)).collect());
    let hunks = compare(kx.iter().map(|s| s.as_ref()), ky.iter().map(|s| s.as_ref()), true);
    let new = || Build { text: String::new(), nums: vec![], kinds: vec![], words: vec![] };
    let mut s = [new(), new()];
    let mut out = Out { lines: x.len().max(y.len()) as u64, ..Default::default() };
    let same = |s: &mut [Build; 2], i: Range<usize>, j: usize, first: bool, last: bool| {
        let n = i.len();
        let (head, tail) = (if first { 0 } else { AROUND }, if last { 0 } else { AROUND });
        let hide = if o.only && n > head + tail + 1 { head..n - tail } else { n..n };
        for k in 0..n {
            if k == hide.start && !hide.is_empty() {
                let t = format!("⋯ {} iguais", crate::plural(hide.len(), "linha", "linhas")).replace("1 linha iguais", "1 linha igual");
                s[0].row(&t, None, Kind::Skip);
                s[1].row(&t, None, Kind::Skip);
            }
            if !hide.contains(&k) {
                s[0].row(x[i.start + k], Some(i.start + k), Kind::Same);
                s[1].row(y[j + k], Some(j + k), Kind::Same);
            }
        }
    };
    let (mut i, mut j) = (0, 0);
    for (p, q) in &hunks {
        same(&mut s, i..p.start, j, i == 0, false);
        let from = s[0].nums.len();
        let (u, v) = (&x[p.clone()], &y[q.clone()]);
        let mut pairs = partners(u, v);
        pairs.push((u.len(), v.len()));
        let (mut a, mut b) = (0, 0);
        for (c, d) in pairs {
            // o que não tem par fica lado a lado, cada um com a sua cor
            for k in 0..(c - a).max(d - b) {
                let (l, r) = ((a + k < c).then_some(a + k), (b + k < d).then_some(b + k));
                s[0].row(l.map_or("", |l| u[l]), l.map(|l| p.start + l), if l.is_some() { Kind::Removed } else { Kind::Gap });
                s[1].row(r.map_or("", |r| v[r]), r.map(|r| q.start + r), if r.is_some() { Kind::Added } else { Kind::Gap });
                out.removed += l.is_some() as usize;
                out.added += r.is_some() as usize;
            }
            if c < u.len() && d < v.len() {
                let w = inside(u[c], v[d], o);
                for (k, (t, n)) in [(u[c], p.start + c), (v[d], q.start + d)].into_iter().enumerate() {
                    s[k].row(t, Some(n), Kind::Changed);
                    let at = s[k].text.len() - t.len();
                    s[k].words.extend(w[k].iter().map(|r| at + r.start..at + r.end));
                }
                out.changed += 1;
            }
            (a, b) = (c + 1, d + 1);
        }
        out.hunks.push(from..s[0].nums.len());
        (i, j) = (p.end, q.end);
    }
    same(&mut s, i..x.len(), j, i == 0, true);
    out.eol = hunks.is_empty() && a != b && x == y;
    out.sides = s.map(|b| Pad { text: Rope::from_str(&b.text), nums: Arc::new(b.nums), kinds: Arc::new(b.kinds), words: Arc::new(b.words) });
    out
}

/// De onde vem o texto de um lado.
pub struct Side {
    pub name: String,
    pub path: Option<PathBuf>,
    /// Aba aberta: o que for editado nela aparece aqui.
    pub tab: Option<u64>,
    pub text: Rope,
    pub rev: u64,
    loader: Option<Loader>,
    pub error: Option<String>,
    pub buf: Buffer,
    pub view: View,
}

impl Side {
    pub fn tab(id: u64, name: String, path: Option<PathBuf>) -> Side {
        Side { name, path, tab: Some(id), text: Rope::new(), rev: 0, loader: None, error: None, buf: Buffer::default(), view: View::default() }
    }
    pub fn file(ctx: &egui::Context, name: String, p: PathBuf) -> Side {
        let mut s = Side { tab: None, ..Side::tab(0, name, Some(p)) };
        s.load(ctx);
        s
    }
    fn load(&mut self, ctx: &egui::Context) {
        if let (None, Some(p)) = (self.tab, self.path.clone()) {
            let l = Loader::start(p, None);
            l.attach(ctx);
            self.loader = Some(l);
        }
    }
    fn poll(&mut self) {
        let Some(d) = self.loader.as_ref().and_then(|l| l.take()).filter(|d| d.complete) else { return };
        self.loader = None;
        self.error = match d.error {
            Some(e) => Some(e),
            None if d.big.is_some() || d.text.len_bytes() > MAX => Some(TOO_BIG.into()),
            None if d.binary => Some("não parece ser um arquivo de texto".into()),
            None => None,
        };
        if self.error.is_none() {
            self.text = d.text;
            self.rev += 1;
        }
    }
}

pub const TOO_BIG: &str = "é grande demais para comparar (mais de 64 MB)";

pub struct Compare {
    pub sides: [Side; 2],
    pub o: Opts,
    pub out: Option<Out>,
    key: Option<(u64, u64, Opts)>,
    /// Opções do que está na tela.
    shown: Opts,
    job: Option<Receiver<Out>>,
    /// Lado em que se clicou por último: localizar e copiar valem para ele.
    pub on: usize,
    /// Lugar da tela no último quadro, igual nos dois lados.
    pub place: (usize, f64, f64),
}

impl Compare {
    pub fn new(a: Side, b: Side, o: Opts) -> Compare {
        Compare { sides: [a, b], o, out: None, key: None, shown: o, job: None, on: 1, place: (0, 0.0, 0.0) }
    }
    pub fn title(&self) -> String {
        let [a, b] = [&self.sides[0].name, &self.sides[1].name];
        if a == b { format!("{a} (comparar)") } else { format!("{a} ↔ {b}") }
    }
    pub fn error(&self) -> Option<String> {
        self.sides.iter().find_map(|s| s.error.as_ref().map(|e| format!("\"{}\" {e}", s.name)))
    }
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.sides.iter().any(|s| s.loader.is_some())
    }
    pub fn reload(&mut self, ctx: &egui::Context) {
        self.sides.iter_mut().for_each(|s| s.load(ctx));
    }
    pub fn swap(&mut self) {
        self.sides.swap(0, 1);
        self.on = 1 - self.on;
        self.key = None;
    }

    pub fn sync(&mut self, ctx: &egui::Context) {
        self.sides.iter_mut().for_each(|s| s.poll());
        match self.job.as_ref().map(|j| j.try_recv()) {
            Some(Ok(o)) => {
                self.job = None;
                self.put(o);
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.job = None;
                self.sides[0].error = Some("não pôde ser comparado".into());
            }
            _ => {}
        }
        let key = (self.sides[0].rev, self.sides[1].rev, self.o);
        // a comparação em andamento termina antes; a próxima parte do mais novo
        if self.busy() || self.key == Some(key) || self.error().is_some() || self.sides.iter().any(|s| s.rev == 0) {
            return;
        }
        self.key = Some(key);
        let (a, b, o) = (self.sides[0].text.clone(), self.sides[1].text.clone(), self.o);
        if a.len_bytes() + b.len_bytes() < 256 << 10 {
            return self.put(run(&a.to_string(), &b.to_string(), &o));
        }
        let ((tx, rx), ctx) = (channel(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run(&a.to_string(), &b.to_string(), &o));
            ctx.request_repaint();
        });
        self.job = Some(rx);
    }

    fn put(&mut self, o: Out) {
        let first = self.out.is_none();
        // outra forma de comparar muda as linhas da tela: volta à mesma do arquivo
        let turned = self.shown != self.o && !first;
        let row = self.row();
        let keep = (0..=row).rev().find_map(|r| self.line(self.on, r)).filter(|_| turned);
        self.shown = self.o;
        for k in 0..2 {
            let (s, other) = (&mut self.sides[k], o.sides[1 - k].text.clone());
            let l = s.buf.text().char_to_line(s.buf.sel.head);
            s.buf = Buffer::new(o.sides[k].text.clone());
            s.buf.eol = Eol::Lf;
            // o cursor fica na mesma linha da tela
            let t = s.buf.text().clone();
            let at = Sel::at(t.line_to_char(l.min(t.len_lines() - 1)));
            s.buf.select(at);
            s.view.beside = Some(other);
            s.view.bare = k == 0;
            let lang = lang::detect(&s.name, &t).filter(|_| t.len_bytes() <= hl::MAX);
            if lang.map(|l| l.id) != s.view.hl.as_ref().map(|h| h.lang.id) {
                s.view.hl = lang.and_then(Highlighter::new);
            }
        }
        // as duas margens precisam ter a mesma largura
        if self.sides.iter().any(|s| s.view.hl.is_none()) {
            self.sides.iter_mut().for_each(|s| s.view.hl = None);
        }
        let to = o.hunks.first().map(|h| h.start);
        self.out = Some(o);
        if let (true, Some(l)) = (first, to) {
            self.show_row(l);
        }
        if let Some(n) = keep {
            self.go(n);
        }
    }

    pub fn nums(&self, k: usize) -> Nums {
        self.out.as_ref().map_or(Nums::Own, |o| Nums::Pair(o.sides[k].nums.clone(), o.lines))
    }

    pub fn show_row(&mut self, l: usize) {
        for s in &mut self.sides {
            let t = s.buf.text();
            let at = t.line_to_char(l.min(t.len_lines() - 1));
            s.buf.select(Sel::at(at));
            (s.view.reveal, s.view.middle) = (true, true);
        }
    }
    pub fn row(&self) -> usize {
        let b = &self.sides[self.on].buf;
        b.text().char_to_line(b.sel.head)
    }
    /// Número da linha `row` no arquivo do lado `k`.
    pub fn line(&self, k: usize, row: usize) -> Option<u64> {
        self.out.as_ref()?.sides[k].nums.get(row).copied().filter(|n| *n != GAP)
    }
    /// Diferença em que o cursor está.
    pub fn hunk(&self) -> Option<usize> {
        let r = self.row();
        self.out.as_ref()?.hunks.iter().position(|h| h.contains(&r))
    }
    pub fn step(&mut self, back: bool) -> bool {
        let r = self.row();
        let Some(o) = &self.out else { return false };
        let to = if back { o.hunks.iter().rev().find(|h| h.end <= r).or(o.hunks.last()) } else { o.hunks.iter().find(|h| h.start > r).or(o.hunks.first()) };
        let Some(l) = to.map(|h| h.start) else { return false };
        self.show_row(l);
        true
    }
    /// Vai para a linha `n` (de 0) do lado ativo.
    pub fn go(&mut self, n: u64) {
        let Some(o) = &self.out else { return };
        let v = &o.sides[self.on].nums;
        if let Some(r) = v.iter().rposition(|x| *x != GAP && *x <= n) {
            self.show_row(r);
        }
    }
}

/// O que se pediu na tela da comparação.
pub enum Act {
    /// Abrir o lado `k` na linha.
    Open(usize, u64),
}

impl Compare {
    pub fn show(&mut self, ui: &mut Ui, p: &theme::Palette, look: &Look, hits: &[Range<usize>]) -> (Reply, Option<Act>) {
        let ctx = ui.ctx().clone();
        let (mut reply, mut act) = (Reply::default(), None);
        if let Some(e) = self.error() {
            ui.centered_and_justified(|ui| ui.label(RichText::new(format!("Não foi possível comparar.\n\n{e}")).color(p.text_muted)));
            return (reply, None);
        }
        let mut step = None;
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::icon_button_sized(ui, icons::ARROW_UP, "Diferença anterior (Alt+↑)", 34.0, None).clicked() {
                step = Some(true);
            }
            if widgets::icon_button_sized(ui, icons::ARROW_DOWN, "Próxima diferença (Alt+↓)", 34.0, None).clicked() {
                step = Some(false);
            }
            for (on, label, tip) in [
                (&mut self.o.only, "Só as diferenças", "Esconder os trechos iguais"),
                (&mut self.o.space, "Ignorar espaços", "Espaços e tabulações a mais ou a menos não contam"),
                (&mut self.o.case, "Ignorar maiúsculas", "\"Texto\" e \"texto\" são iguais"),
            ] {
                if crate::toggle(ui, *on, label).on_hover_text(tip).clicked() {
                    *on = !*on;
                }
            }
            if widgets::icon_button_sized(ui, icons::ARROWS_LEFT_RIGHT, "Trocar os lados", 34.0, None).clicked() {
                self.swap();
            }
            let text = match &self.out {
                None => "Comparando…".into(),
                Some(o) if o.hunks.is_empty() => if o.eol { "Iguais: só o fim de linha muda".into() } else { "Nenhuma diferença".to_string() },
                Some(o) => {
                    let mut v = vec![];
                    for (n, one, many) in [(o.changed, "mudada", "mudadas"), (o.removed, "só à esquerda", "só à esquerda"), (o.added, "só à direita", "só à direita")] {
                        if n > 0 {
                            v.push(crate::plural(n, one, many));
                        }
                    }
                    let at = self.hunk().map_or(String::new(), |i| format!("{} de ", crate::thousands(i + 1)));
                    format!("{at}{} · linhas: {}", crate::plural(o.hunks.len(), "diferença", "diferenças"), v.join(", "))
                }
            };
            ui.add(egui::Label::new(RichText::new(text).font(font(13.0)).color(p.text_muted)).extend());
        });
        if let Some(b) = step {
            self.step(b);
        }
        let rect = ui.available_rect_before_wrap();
        ui.advance_cursor_after_rect(rect);
        let gap = 16.0;
        let w = ((rect.width() - gap) / 2.0).floor();
        for k in 0..2 {
            let x = rect.left() + k as f32 * (w + gap);
            let s = &self.sides[k];
            let mut job = egui::text::LayoutJob::simple_singleline(s.name.clone(), font_semibold(13.0), if self.on == k { p.primary } else { p.text });
            if let Some(d) = s.path.as_ref().and_then(|f| f.parent()) {
                job.append(&d.display().to_string(), 8.0, egui::TextFormat { font_id: font(12.0), color: p.text_muted, ..Default::default() });
            }
            job.wrap = egui::text::TextWrapping::truncate_at_width(w - 12.0);
            let g = ui.painter().layout_job(job);
            let r = Rect::from_min_size(pos2(x, rect.top()), vec2(w, 24.0));
            ui.painter().galley(pos2(x + 6.0, r.center().y - g.size().y / 2.0), g, p.text);
            if let Some(f) = &s.path {
                ui.interact(r, ui.id().with(("nome", k)), Sense::hover()).on_hover_text(f.display().to_string());
            }
        }
        let Some(out) = &self.out else { return (reply, None) };
        let top = rect.top() + 28.0;
        // o que houver a mais ou a menos, num relance; clicar leva até lá
        let strip = Rect::from_min_max(pos2(rect.left() + w + 3.0, top), pos2(rect.left() + w + gap - 3.0, rect.bottom()));
        let r = ui.interact(strip, ui.id().with("mapa"), Sense::click_and_drag());
        ui.painter().rect_filled(strip, 4.0, theme::mix(p.layer, p.text, 0.05));
        let rows = out.sides[0].nums.len().max(1) as f32;
        let tint = |k: Kind| match k {
            Kind::Changed => p.primary,
            Kind::Removed => p.danger,
            _ => GREEN,
        };
        let mut last = f32::MIN;
        for h in &out.hunks {
            let (a, b) = (strip.top() + strip.height() * h.start as f32 / rows, strip.top() + strip.height() * h.end as f32 / rows);
            // milhares de marcas no mesmo ponto valem por uma
            if b.max(a + 2.0) <= last + 0.5 {
                continue;
            }
            last = b.max(a + 2.0);
            let mut k = out.sides[0].kinds[h.start];
            if k == Kind::Gap {
                k = Kind::Added;
            } else if k == Kind::Removed && out.sides[1].kinds[h.start] == Kind::Added {
                k = Kind::Changed;
            }
            ui.painter().rect_filled(Rect::from_min_max(pos2(strip.left() + 2.0, a), pos2(strip.right() - 2.0, last)), 1.0, tint(k));
        }
        let mut jump = None;
        if let (true, Some(m)) = (r.is_pointer_button_down_on() || r.clicked(), r.interact_pointer_pos()) {
            let l = ((m.y - strip.top()) / strip.height() * rows).max(0.0) as usize;
            // a diferença mais próxima do clique
            jump = out.hunks.iter().map(|h| h.start).min_by_key(|s| s.abs_diff(l)).filter(|_| ctx.input(|i| i.pointer.any_pressed()));
        }
        r.on_hover_cursor(egui::CursorIcon::PointingHand);
        let back = |c: Color32, k: f32| theme::mix(p.layer, c, k);
        let deep = if p.dark { 1.0 } else { 0.8 };
        let mut fill = [Color32::TRANSPARENT; KINDS];
        fill[Kind::Changed as usize] = back(p.primary, 0.13 * deep);
        fill[Kind::Removed as usize] = back(p.danger, 0.22 * deep);
        fill[Kind::Added as usize] = back(GREEN, 0.24 * deep);
        fill[Kind::Gap as usize] = back(p.text, 0.045);
        fill[Kind::Skip as usize] = back(p.text, 0.06);
        let word = back(p.primary, 0.38 * deep);
        let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        for k in 0..2 {
            let pane = Rect::from_min_size(pos2(rect.left() + k as f32 * (w + gap), top), vec2(w, rect.bottom() - top));
            if press.is_some_and(|m| pane.contains(m)) {
                self.on = k;
            }
            let o = self.out.as_ref().unwrap();
            let look = Look {
                marks: Some(Marks { kinds: o.sides[k].kinds.clone(), words: o.sides[k].words.clone(), fill, word }),
                nums: self.nums(k),
                // o teclado é do lado em que se clicou
                active: look.active && k == self.on,
                ..look.clone()
            };
            let [a, b] = &mut self.sides;
            let (s, other) = if k == 0 { (a, b) } else { (b, a) };
            s.view.share_width(&other.view);
            let mut c = ui.new_child(egui::UiBuilder::new().id_salt(("lado", k)).max_rect(pane).layout(Layout::top_down(Align::Min)));
            c.set_clip_rect(pane.intersect(ui.clip_rect()));
            let r = s.view.show(&mut c, &mut s.buf, if k == self.on { hits } else { &[] }, &look);
            if s.view.place() != self.place {
                // quem rolou leva o outro lado junto
                self.place = s.view.place();
                other.view.set_place(self.place);
                ctx.request_repaint();
            }
            reply.denied |= r.denied;
            if r.zoom > 0.0 {
                reply.zoom = r.zoom;
            }
            if r.enter {
                let row = s.buf.text().char_to_line(s.buf.sel.head);
                act = self.line(k, row).map(|l| Act::Open(k, l));
            }
        }
        if let Some(l) = jump {
            self.show_row(l);
            ctx.request_repaint();
        }
        (reply, act)
    }
}

/// O mesmo verde nos dois temas: só entra misturado ao fundo.
const GREEN: Color32 = Color32::from_rgb(0x2E, 0xA0, 0x43);

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(o: &Out) -> Vec<String> {
        (0..o.sides[0].nums.len())
            .map(|i| {
                let f = |k: usize| {
                    let p = &o.sides[k];
                    let c = b"=~-+. "[p.kinds[i] as usize] as char;
                    format!("{c}{}", p.text.line(i).to_string().trim_end_matches('\n'))
                };
                format!("{}|{}", f(0), f(1))
            })
            .collect()
    }

    #[test]
    fn aligns_and_marks() {
        let o = run("um\ndois\ntrês quatro cinco\nseis\nfim", "um\ntrês quatro CINCO\nseis\nsete\nfim", &Opts::default());
        assert_eq!(rows(&o), ["=um|=um", "-dois|.", "~três quatro cinco|~três quatro CINCO", "=seis|=seis", ".|+sete", "=fim|=fim"]);
        assert_eq!((o.changed, o.removed, o.added, o.hunks.clone()), (1, 1, 1, vec![1..3, 4..5]));
        for (k, w) in ["cinco", "CINCO"].iter().enumerate() {
            let p = &o.sides[k];
            assert_eq!(p.words.iter().map(|r| p.text.byte_slice(r.clone()).to_string()).collect::<Vec<_>>(), [w.to_string()]);
        }
        assert_eq!(o.sides[1].nums[..3], [0, GAP, 1]);
    }

    #[test]
    fn options() {
        let (a, b) = ("a  b \nX\nc", "a b\nx\nc");
        assert_eq!(run(a, b, &Opts::default()).hunks.len(), 1);
        assert_eq!(run(a, b, &Opts { space: true, ..Default::default() }).hunks, [1..2]);
        assert!(run(a, b, &Opts { space: true, case: true, only: false }).hunks.is_empty());
        let o = run("a\r\nb\r\n", "a\nb\n", &Opts::default());
        assert!(o.hunks.is_empty() && o.eol);
        assert!(!run("a", "a", &Opts::default()).eol);
        // só as diferenças
        let a: String = (0..100).map(|i| format!("{i}\n")).collect();
        let o = run(&a, &a.replace("50\n", "cinquenta\n"), &Opts { only: true, ..Default::default() });
        let v = rows(&o);
        assert_eq!((v.len(), v[0].as_str(), v[4].as_str()), (9, " ⋯ 47 linhas iguais| ⋯ 47 linhas iguais", "-50|+cinquenta"));
        assert_eq!(o.hunks, [4..5]);
    }

    /// `FITXT_DIFF="a|b"`: tempo e linhas, para comparar com o diff.
    #[test]
    fn measure() {
        let Ok(v) = std::env::var("FITXT_DIFF") else { return };
        let (a, b) = v.split_once('|').unwrap();
        let (a, b) = (std::fs::read_to_string(a).unwrap(), std::fs::read_to_string(b).unwrap());
        let t = std::time::Instant::now();
        let o = run(&a, &b, &Opts::default());
        eprintln!("{} trechos, -{} +{}, {:?}", o.hunks.len(), o.removed + o.changed, o.added + o.changed, t.elapsed());
    }

    /// Os dois lados, sem os vazios, são sempre os textos originais.
    #[test]
    fn nothing_is_lost() {
        let mut seed = 7u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        for _ in 0..300 {
            let mut make = |n: u32| (0..rnd(n)).map(|_| ["a", "b c", "b d", "", "ação x", "ação y z"][rnd(6) as usize]).collect::<Vec<_>>().join(["\n", "\r\n", "\r"][rnd(3) as usize]);
            let (a, b) = (make(14), make(14));
            let o = run(&a, &b, &Opts::default());
            for (k, s) in [&a, &b].into_iter().enumerate() {
                let p = &o.sides[k];
                let v: Vec<String> = (0..p.nums.len()).filter(|i| p.nums[*i] != GAP).map(|i| p.text.line(i).to_string().trim_end_matches('\n').to_string()).collect();
                assert_eq!(v, lines(s), "{a:?} {b:?}");
                assert_eq!(p.text.len_lines(), p.nums.len());
            }
            assert_eq!(o.sides[0].nums.len(), o.sides[1].nums.len());
        }
    }
}
