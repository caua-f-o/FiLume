//! CSV e TSV em tabela, só para leitura. O texto continua sendo o do arquivo:
//! aqui só se guarda onde cada registro começa, e as células são separadas na
//! hora de mostrar. Ordenar e filtrar mudam a ordem de exibição, nunca o texto.

use crate::search::Query;
use crate::view::bar;
use egui::{pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Event, EventFilter, Key, Rect, Sense, Stroke, Ui};
use filume_ui::{icons, theme, theme::font, theme::font_semibold, widgets};
use ropey::Rope;
use std::cmp::Ordering as Cmp;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

pub const SEPS: [(u8, &str); 4] = [(b';', "Ponto e vírgula"), (b',', "Vírgula"), (b'\t', "Tabulação"), (b'|', "Barra vertical")];
/// Até este tamanho a tabela é montada no próprio quadro.
const INSTANT: usize = 1 << 20;
/// Aspas que nunca fecham: depois disto elas deixam de atravessar linhas.
const LONGEST: usize = 1 << 20;
const SAMPLE: usize = 500;
const MIN_W: f32 = 48.0;
const MAX_W: f32 = 360.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    /// Vírgula como sinal decimal?
    Number(bool),
    /// Mês antes do dia?
    Date(bool),
}

pub struct Grid {
    text: Rope,
    /// Byte em que cada registro começa.
    starts: Vec<u32>,
    pub sep: u8,
    /// O primeiro registro parece título das colunas.
    head: bool,
    pub cols: usize,
    kinds: Vec<Kind>,
    /// Só o começo do arquivo foi visto.
    partial: bool,
}

/// Anda pelos registros: aspas só valem abertas no começo da célula.
struct Scan {
    sep: u8,
    quoted: bool,
    /// Começo de célula.
    fresh: bool,
    /// Aspas dentro de aspas: a próxima decide se fecha.
    pending: bool,
    cr: bool,
}

impl Scan {
    fn new(sep: u8) -> Scan {
        Scan { sep, quoted: false, fresh: true, pending: false, cr: false }
    }
}

fn index(t: &Rope, from: usize, to: usize, sep: u8, cancel: &AtomicBool) -> Option<Vec<u32>> {
    let mut v = vec![from as u32];
    let mut s = Scan::new(sep);
    // onde as aspas abertas começaram, e se elas ainda podem atravessar linhas
    let (mut open, mut cross) = (0, true);
    let mut at = from;
    'again: loop {
        let slice = t.byte_slice(at..to);
        for c in slice.chunks() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            for b in c.bytes() {
                let here = at;
                at += 1;
                if s.cr {
                    s.cr = false;
                    if b == b'\n' {
                        *v.last_mut()? = at as u32;
                        continue;
                    }
                }
                if s.quoted {
                    if s.pending {
                        s.pending = false;
                        if b == b'"' {
                            continue;
                        }
                        s.quoted = false; // fechou; segue como texto comum
                    } else {
                        if b == b'"' {
                            s.pending = true;
                        } else if (b == b'\n' || b == b'\r') && !cross || here - open > LONGEST {
                            // aspas soltas: refaz a partir delas, como letra comum
                            cross = false;
                            v.truncate(v.partition_point(|x| *x as usize <= open));
                            at = open + 1;
                            s = Scan { fresh: false, ..Scan::new(sep) };
                            continue 'again;
                        }
                        continue;
                    }
                }
                match b {
                    b'"' if s.fresh => (s.quoted, open, s.fresh) = (true, here, false),
                    b'\n' | b'\r' => {
                        v.push(at as u32);
                        (s.fresh, s.cr) = (true, b == b'\r');
                    }
                    _ => s.fresh = b == s.sep,
                }
            }
        }
        if s.quoted && !s.pending && to == t.len_bytes() {
            cross = false;
            v.truncate(v.partition_point(|x| *x as usize <= open));
            at = open + 1;
            s = Scan { fresh: false, ..Scan::new(sep) };
            continue;
        }
        break;
    }
    // quebra no fim do arquivo não é um registro vazio
    if v.last() == Some(&(to as u32)) {
        v.pop();
    }
    Some(v)
}

/// Células de um registro: onde cada uma está, já sem as aspas de fora.
pub fn cells(s: &str, sep: u8) -> Vec<(Range<usize>, bool)> {
    let s = s.strip_suffix("\r\n").or_else(|| s.strip_suffix(['\n', '\r'])).unwrap_or(s);
    let b = s.as_bytes();
    let mut v = Vec::new();
    let mut i = 0;
    loop {
        if b.get(i) == Some(&b'"') {
            let mut j = i + 1;
            while j < b.len() && (b[j] != b'"' || b.get(j + 1) == Some(&b'"')) {
                j += if b[j] == b'"' { 2 } else { 1 };
            }
            // só é célula com aspas se elas fecham logo antes do separador
            if j < b.len() && b.get(j + 1).is_none_or(|c| *c == sep) {
                v.push((i + 1..j, true));
                if j + 1 >= b.len() {
                    return v;
                }
                i = j + 2;
                continue;
            }
            // lixo depois das aspas: vai até o separador seguinte
            let from = j.min(b.len());
            let e = b[from..].iter().position(|c| *c == sep).map(|p| from + p);
            let e = if from == b.len() { b[i..].iter().position(|c| *c == sep).map(|p| i + p) } else { e };
            v.push((i..e.unwrap_or(b.len()), false));
            match e {
                Some(e) => i = e + 1,
                None => return v,
            }
            continue;
        }
        match b[i.min(b.len())..].iter().position(|c| *c == sep) {
            Some(p) => {
                v.push((i..i + p, false));
                i += p + 1;
            }
            None => {
                v.push((i.min(b.len())..b.len(), false));
                return v;
            }
        }
    }
}

fn values(s: &str, sep: u8) -> Vec<String> {
    cells(s, sep).into_iter().map(|(r, q)| if q { s[r].replace("\"\"", "\"") } else { s[r].to_string() }).collect()
}

/// O separador que divide as primeiras linhas do mesmo jeito.
pub fn sniff(t: &Rope, name: &str) -> Option<u8> {
    let head: String = t.byte_slice(..char_floor(t, 64 << 10)).to_string();
    let first = head.lines().next().unwrap_or_default();
    if let Some(s) = first.trim_start_matches('\u{feff}').strip_prefix("sep=") {
        return s.bytes().next().filter(|_| s.len() == 1);
    }
    let r = Rope::from_str(&head);
    let mut best: Option<(f64, u8)> = None;
    for (k, (sep, _)) in SEPS.iter().enumerate() {
        let Some(mut v) = index(&r, 0, r.len_bytes(), *sep, &AtomicBool::new(false)) else { continue };
        if v.len() > 2 && head.len() < t.len_bytes() {
            v.pop(); // o último pode estar cortado
        }
        v.truncate(100);
        let mut n: HashMap<usize, usize> = HashMap::new();
        let mut rows = 0;
        for (i, a) in v.iter().enumerate() {
            let e = v.get(i + 1).map_or(head.len(), |e| *e as usize);
            let s = &head[*a as usize..e];
            if !s.trim().is_empty() {
                rows += 1;
                let v = cells(s, *sep);
                // aspas partidas ao meio: este separador está dentro de uma célula
                let torn = v.iter().any(|(r, q)| !q && s[r.clone()].matches('"').count() % 2 == 1);
                *n.entry(if torn { 0 } else { v.len() }).or_default() += 1;
            }
        }
        let Some((cols, same)) = n.into_iter().filter(|(c, _)| *c > 1).max_by_key(|(c, n)| (*n, *c)) else { continue };
        let tsv = *sep == b'\t' && name.to_lowercase().ends_with(".tsv");
        // regularidade vale mais; empatando, vírgula por último: ela também é decimal
        let rank = [1.0, 3.0, 0.0, 2.0][k];
        let score = same as f64 / rows as f64 + (cols.min(50) as f64) * 1e-4 - rank * 0.05 + if tsv { 1.0 } else { 0.0 };
        if same * 2 > rows && best.is_none_or(|b| score > b.0) {
            best = Some((score, *sep));
        }
    }
    best.map(|b| b.1)
}

fn char_floor(t: &Rope, b: usize) -> usize {
    if b >= t.len_bytes() { t.len_bytes() } else { t.char_to_byte(t.byte_to_char(b)) }
}

/// Vírgula ou ponto como decimal. `None` se não é número.
pub fn number(s: &str, comma: bool) -> Option<f64> {
    let s = s.trim();
    let (mut neg, mut s) = (false, s);
    if let Some(x) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        (neg, s) = (true, x);
    }
    for cut in ["-", "+", "\u{2212}"] {
        if let Some(x) = s.strip_prefix(cut) {
            (neg, s) = (neg != (cut != "+"), x.trim_start());
            break;
        }
    }
    for c in ["R$", "US$", "$", "€", "£"] {
        if let Some(x) = s.strip_prefix(c) {
            s = x.trim_start();
            if let Some(x) = s.strip_prefix('-') {
                (neg, s) = (!neg, x);
            }
            break;
        }
    }
    let s = s.strip_suffix('%').unwrap_or(s).trim_end();
    if !s.bytes().next().is_some_and(|b| b.is_ascii_digit() || b == b'.' || b == b',') {
        return None;
    }
    let (dec, group) = if comma { (',', '.') } else { ('.', ',') };
    let (int, frac) = s.split_once(dec).map_or((s, ""), |(a, b)| (a, b));
    let mut clean = String::with_capacity(s.len());
    let mut parts = int.split([group, ' ', '\u{a0}', '\u{202f}']);
    let first = parts.next()?;
    clean.push_str(first);
    let mut grouped = false;
    for p in parts {
        if p.len() != 3 || first.is_empty() || first.len() > 3 {
            return None;
        }
        grouped = true;
        clean.push_str(p);
    }
    let (frac, exp) = match frac.split_once(['e', 'E']) {
        Some((f, e)) if !grouped => (f, Some(e)),
        _ => (frac, None),
    };
    if !frac.bytes().all(|b| b.is_ascii_digit()) || exp.is_some_and(|e| e.parse::<i32>().is_err()) {
        return None;
    }
    if exp.is_none() && !clean.bytes().all(|b| b.is_ascii_digit()) && !clean.contains(['e', 'E']) || clean.is_empty() && frac.is_empty() {
        return None;
    }
    if !frac.is_empty() {
        clean.push('.');
        clean.push_str(frac);
    }
    if let Some(e) = exp {
        clean.push('e');
        clean.push_str(e);
    }
    clean.parse::<f64>().ok().filter(|x| x.is_finite()).map(|x| if neg { -x } else { x })
}

/// Código com zeros à esquerda ou comprido demais: é nome, não quantidade.
fn code(s: &str) -> bool {
    let d = s.trim();
    let n = d.bytes().filter(|b| b.is_ascii_digit()).count();
    d.len() > 1 && d.starts_with('0') && d.bytes().all(|b| b.is_ascii_digit()) || n > 15
}

/// Data em um número que cresce com o tempo.
fn date(s: &str, month_first: bool) -> Option<f64> {
    let (d, h) = s.trim().split_once([' ', 'T']).map_or((s.trim(), ""), |(a, b)| (a, b));
    let mut p = d.split(['/', '-', '.']);
    let (a, b, c) = (p.next()?, p.next()?, p.next()?);
    if p.next().is_some() || [a, b, c].iter().any(|x| x.is_empty() || x.len() > 4 || !x.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n = |s: &str| s.parse::<u32>().ok();
    let (y, m, day) = if a.len() == 4 {
        (n(a)?, n(b)?, n(c)?)
    } else if c.len() == 4 || c.len() == 2 {
        let y = n(c)?;
        let y = if c.len() == 4 { y } else if y < 70 { 2000 + y } else { 1900 + y };
        if month_first { (y, n(a)?, n(b)?) } else { (y, n(b)?, n(a)?) }
    } else {
        return None;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut secs = 0.0;
    if !h.is_empty() {
        let mut p = h.trim_end_matches('Z').split(':');
        for k in [3600.0, 60.0, 1.0] {
            match p.next() {
                Some(x) => secs += x.get(..x.len().min(2))?.parse::<f64>().ok()? * k,
                None => break,
            }
        }
    }
    Some(((y * 12 + m) * 31 + day) as f64 * 86400.0 + secs)
}

/// Minúsculas e sem acento, para ordenar como numa lista telefônica.
fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

fn kind_of(v: &[&str], semicolon: bool) -> Kind {
    let v: Vec<&str> = v.iter().copied().filter(|s| !s.trim().is_empty()).collect();
    if v.is_empty() {
        return Kind::Text;
    }
    let most = |n: usize| n * 10 >= v.len() * 9;
    if v.iter().filter(|s| code(s)).count() * 10 < v.len().max(10) {
        // quem decide é a célula que só faz sentido de um jeito
        let count = |c: bool| v.iter().filter(|s| number(s, c).is_some()).count();
        let (dot, comma) = (count(false), count(true));
        if most(dot.max(comma)) {
            return Kind::Number(if dot == comma { semicolon } else { comma > dot });
        }
    }
    let (dm, md) = (v.iter().filter(|s| date(s, false).is_some()).count(), v.iter().filter(|s| date(s, true).is_some()).count());
    if most(dm.max(md)) { Kind::Date(md > dm) } else { Kind::Text }
}

impl Grid {
    pub fn build(text: &Rope, sep: u8, limit: usize, cancel: &AtomicBool) -> Option<Grid> {
        let end = char_floor(text, limit);
        let partial = end < text.len_bytes();
        // "sep=;" é uma instrução para o Excel, não um registro
        let first = text.line(0);
        let from = if first.len_chars() < 9 && first.to_string().trim_start_matches('\u{feff}').starts_with("sep=") { text.line_to_byte(1.min(text.len_lines() - 1)) } else { 0 };
        let mut starts = index(text, from, end, sep, cancel)?;
        if partial && starts.len() > 1 {
            starts.pop();
        }
        let mut g = Grid { text: text.clone(), starts, sep, head: false, cols: 1, kinds: vec![], partial };
        let rows: Vec<Vec<String>> = (0..g.starts.len().min(SAMPLE)).map(|i| g.record(i)).collect();
        g.cols = rows.iter().map(|r| r.len()).max().unwrap_or(1);
        let col = |c: usize, from: usize| -> Vec<&str> { rows[from.min(rows.len())..].iter().filter_map(|r| r.get(c).map(|s| s.as_str())).collect() };
        g.kinds = (0..g.cols).map(|c| kind_of(&col(c, 1), sep == b';')).collect();
        if let Some(r) = rows.first() {
            let plain = r.iter().all(|s| number(s, true).or(number(s, false)).is_none() && date(s, false).is_none());
            let full = r.iter().filter(|s| !s.trim().is_empty()).count() * 2 > g.cols;
            let mut names: Vec<&str> = r.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
            let n = names.len();
            names.sort_unstable();
            names.dedup();
            g.head = plain && full && names.len() == n && rows.len() > 1;
            if !g.head {
                g.kinds = (0..g.cols).map(|c| kind_of(&col(c, 0), sep == b';')).collect();
            }
        }
        Some(g)
    }
    fn range(&self, i: usize) -> Range<usize> {
        let a = self.starts[i] as usize;
        a..self.starts.get(i + 1).map_or(self.text.len_bytes(), |e| *e as usize)
    }
    fn raw(&self, i: usize) -> String {
        self.text.byte_slice(self.range(i)).to_string()
    }
    fn record(&self, i: usize) -> Vec<String> {
        values(&self.raw(i), self.sep)
    }
    /// Lugar de uma célula no texto, em bytes.
    fn place(&self, i: usize, c: usize) -> Range<usize> {
        let a = self.starts[i] as usize;
        let s = self.raw(i);
        let v = cells(&s, self.sep);
        let r = v.get(c).or(v.last()).map(|x| x.0.clone()).unwrap_or(0..0);
        a + r.start..a + r.end
    }
    fn at_byte(&self, b: usize) -> usize {
        self.starts.partition_point(|s| *s as usize <= b).saturating_sub(1)
    }
    fn kind(&self, c: usize) -> Kind {
        self.kinds.get(c).copied().unwrap_or(Kind::Text)
    }
    fn value(&self, c: usize, s: &str) -> Option<f64> {
        match self.kind(c) {
            Kind::Number(comma) => number(s, comma),
            Kind::Date(m) => date(s, m),
            Kind::Text => None,
        }
    }

    /// Registros na ordem pedida, já sem o título.
    fn order(&self, head: bool, sort: Option<(usize, bool)>, only: Option<&(Query, bool)>, cancel: &AtomicBool) -> Option<Vec<u32>> {
        let mut v: Vec<u32> = (head as u32..self.starts.len() as u32).collect();
        if let Some((q, not)) = only {
            let re = q.compile().ok()?;
            let mut out = Vec::new();
            for i in v {
                if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let s = self.raw(i as usize);
                if re.is_match(s.trim_end_matches(['\n', '\r'])) != *not {
                    out.push(i);
                }
            }
            v = out;
        }
        let Some((c, down)) = sort else { return Some(v) };
        /// Vazio por último, sempre; número antes de texto.
        enum Id {
            Num(f64),
            Text(String),
            Empty,
        }
        let mut keys = Vec::with_capacity(v.len());
        for (n, i) in v.iter().enumerate() {
            if n % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let s = self.raw(*i as usize);
            let cell = cells(&s, self.sep).get(c).map(|x| s[x.0.clone()].to_string()).unwrap_or_default();
            let k = if cell.trim().is_empty() { Id::Empty } else { self.value(c, &cell).map_or_else(|| Id::Text(fold(cell.trim())), Id::Num) };
            keys.push((k, *i));
        }
        let turn = |o: Cmp| if down { o.reverse() } else { o };
        keys.sort_by(|a, b| match (&a.0, &b.0) {
            (Id::Num(x), Id::Num(y)) => turn(x.total_cmp(y)),
            (Id::Text(x), Id::Text(y)) => turn(x.cmp(y)),
            (Id::Num(_), Id::Text(_)) => turn(Cmp::Less),
            (Id::Text(_), Id::Num(_)) => turn(Cmp::Greater),
            (Id::Empty, Id::Empty) => Cmp::Equal,
            (Id::Empty, _) => Cmp::Greater,
            (_, Id::Empty) => Cmp::Less,
        });
        Some(keys.into_iter().map(|k| k.1).collect())
    }
}

// ---------------------------------------------------------------- trabalho em segundo plano

struct Job<T> {
    rx: Receiver<Option<T>>,
    cancel: Arc<AtomicBool>,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Job<T> {
    fn start(ctx: &egui::Context, f: impl FnOnce(&AtomicBool) -> Option<T> + Send + 'static) -> Job<T> {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (c, ctx) = (cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f(&c));
            ctx.request_repaint();
        });
        Job { rx, cancel }
    }
}

/// `Some` quando terminou; o trabalho sai do lugar.
fn done<T>(j: &mut Option<Job<T>>) -> Option<Option<T>> {
    let r = match j.as_ref()?.rx.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return None,
        Err(_) => None,
    };
    *j = None;
    Some(r)
}

/// Contas da seleção.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Sums {
    pub cells: usize,
    pub filled: usize,
    pub numbers: usize,
    pub sum: f64,
}

type Cell = (usize, usize);
type OrderKey = (u64, bool, Option<(usize, bool)>, Option<(Query, bool)>);
type SumKey = (OrderKey, Cell, Cell);

pub struct Look<'a> {
    pub p: &'a theme::Palette,
    pub sel: Color32,
    pub hit: Color32,
    pub muted: Color32,
    pub size: f32,
    pub active: bool,
}

#[derive(Default)]
pub struct Reply {
    pub zoom: f32,
    pub copied: usize,
    /// Tentou digitar.
    pub denied: bool,
    /// Ir para o texto da célula (bytes).
    pub open: Option<Range<usize>>,
}

#[derive(Default)]
pub struct Table {
    grid: Option<Arc<Grid>>,
    /// Revisão e separador do que está em `grid`, e se ele cobre tudo.
    rev: Option<(u64, u8)>,
    building: Option<((u64, u8), Job<Grid>)>,
    /// Separador e título escolhidos pela pessoa.
    pub sep: Option<u8>,
    pub head: Option<bool>,
    pub sort: Option<(usize, bool)>,
    /// Filtro pedido: busca e se é ao contrário.
    pub only: Option<(Query, bool)>,
    order: Arc<Vec<u32>>,
    order_key: Option<OrderKey>,
    ordering: Option<(OrderKey, Job<Vec<u32>>)>,
    widths: Vec<f32>,
    cache: HashMap<u32, Rc<Vec<String>>>,
    /// Primeira linha à vista (com fração) e deslocamento lateral.
    top: f64,
    left: f64,
    grab: f32,
    /// Seleção: célula de origem e célula atual (linha mostrada, coluna).
    from: Cell,
    pub to: Cell,
    drag: bool,
    resizing: Option<(usize, f32)>,
    show: bool,
    /// Mostrar o registro que contém este byte assim que der.
    seek: Option<usize>,
    sums: Option<(SumKey, Option<Sums>)>,
    summing: Option<(SumKey, Job<Sums>)>,
}

impl Table {
    /// Deixa a tabela em dia com o texto.
    pub fn sync(&mut self, ctx: &egui::Context, text: &Rope, rev: u64, name: &str) {
        let same = self.rev.is_some_and(|r| r.0 == rev) || self.building.as_ref().is_some_and(|b| b.0.0 == rev);
        let sep = match self.sep {
            Some(s) => s,
            None if same => self.building.as_ref().map(|b| b.0.1).or(self.rev.map(|r| r.1)).unwrap_or(b','),
            None => sniff(text, name).unwrap_or(if name.to_lowercase().ends_with(".tsv") { b'\t' } else { b',' }),
        };
        let key = (rev, sep);
        if let Some((k, mut j)) = self.building.take() {
            let mut slot = Some(j);
            match done(&mut slot) {
                Some(Some(g)) if k == key => self.put(g, key),
                Some(_) => {}
                None => {
                    j = slot.unwrap();
                    if k == key {
                        self.building = Some((k, j));
                    }
                }
            }
        }
        if self.rev != Some(key) || self.grid.as_ref().is_none_or(|g| g.partial) {
            if text.len_bytes() <= INSTANT {
                if let Some(g) = Grid::build(text, sep, usize::MAX, &AtomicBool::new(false)) {
                    self.put(g, key);
                }
            } else if self.building.is_none() {
                // o começo já aparece; o resto vem em segundo plano
                if self.grid.is_none() || self.rev.is_some_and(|r| r.1 != sep) {
                    if let Some(g) = Grid::build(text, sep, INSTANT / 2, &AtomicBool::new(false)) {
                        self.put(g, key);
                    }
                }
                let t = text.clone();
                self.building = Some((key, Job::start(ctx, move |c| Grid::build(&t, sep, usize::MAX, c))));
            }
        }
        // ordem e filtro
        let Some(g) = self.grid.clone() else { return };
        let head = self.head.unwrap_or(g.head);
        let id = self.rev.map_or(0, |r| r.0) << 1 | g.partial as u64;
        let key: OrderKey = (id, head, self.sort, self.only.clone());
        if let Some((k, j)) = self.ordering.take() {
            let mut slot = Some(j);
            match done(&mut slot) {
                Some(Some(v)) if k == key => {
                    self.set_order(v, k);
                }
                Some(_) => {}
                None if k == key => self.ordering = Some((k, slot.unwrap())),
                None => {}
            }
        }
        if self.order_key.as_ref() != Some(&key) && self.ordering.is_none() {
            let (sort, only) = (self.sort, self.only.clone());
            if (sort.is_none() && only.is_none()) || g.text.len_bytes() <= INSTANT {
                // expressão inválida: fica o que estava
                let v = g.order(head, sort, only.as_ref(), &AtomicBool::new(false)).unwrap_or_else(|| self.order.to_vec());
                self.set_order(v, key);
            } else {
                self.ordering = Some((key, Job::start(ctx, move |c| g.order(head, sort, only.as_ref(), c))));
            }
        }
        if self.ordering.is_none() && self.building.is_none() {
            if let Some(b) = self.seek.take() {
                self.go(b);
            }
        }
        self.sum(ctx);
    }

    fn put(&mut self, g: Grid, key: (u64, u8)) {
        if self.rev.is_some_and(|r| r.1 != key.1) {
            self.widths.clear();
            (self.sort, self.from, self.to) = (None, (0, 0), (0, 0));
        }
        self.widths.resize(g.cols, 0.0);
        self.cache.clear();
        self.rev = Some(key);
        self.grid = Some(Arc::new(g));
    }

    fn set_order(&mut self, v: Vec<u32>, key: OrderKey) {
        // a célula atual continua sendo a mesma, onde quer que ela vá parar
        let keep = self.order_key.is_some().then(|| self.order.get(self.to.0).copied()).flatten();
        let moved = self.order_key.as_ref().is_some_and(|k| k.2 != key.2 || k.3 != key.3);
        // ordenou: interessa ver o começo do resultado
        let sorted = key.2.is_some() && self.order_key.as_ref().is_some_and(|k| k.2 != key.2);
        self.order = Arc::new(v);
        self.order_key = Some(key);
        if sorted {
            (self.to.0, self.top) = (0, 0.0);
            self.from = self.to;
            return self.clamp();
        }
        if let (Some(r), true) = (keep, moved) {
            let n = self.order.iter().position(|x| *x == r).unwrap_or(0);
            self.to.0 = n;
            self.from = self.to;
            self.show = true;
        }
        self.clamp();
    }

    fn clamp(&mut self) {
        let m = (self.order.len().saturating_sub(1), self.cols().saturating_sub(1));
        for c in [&mut self.from, &mut self.to] {
            *c = (c.0.min(m.0), c.1.min(m.1));
        }
    }

    /// Ainda montando, ordenando ou filtrando.
    pub fn busy(&self) -> bool {
        self.building.is_some() || self.ordering.is_some()
    }
    pub fn rows(&self) -> usize {
        self.order.len()
    }
    /// Registros do arquivo, sem o título.
    pub fn total(&self) -> usize {
        self.grid.as_ref().map_or(0, |g| g.starts.len().saturating_sub(self.has_head() as usize))
    }
    pub fn cols(&self) -> usize {
        self.grid.as_ref().map_or(0, |g| g.cols)
    }
    pub fn separator(&self) -> u8 {
        self.rev.map_or(b',', |r| r.1)
    }
    pub fn has_head(&self) -> bool {
        self.head.unwrap_or(self.grid.as_ref().is_some_and(|g| g.head))
    }
    fn title(&self, c: usize) -> String {
        let name = self.grid.as_ref().filter(|g| self.has_head() && !g.starts.is_empty()).and_then(|g| g.record(0).get(c).cloned()).filter(|s| !s.trim().is_empty());
        name.unwrap_or_else(|| letters(c))
    }

    /// Leva até o byte `b` do texto.
    pub fn reveal(&mut self, b: usize) {
        self.seek = Some(b);
    }
    fn go(&mut self, b: usize) {
        let Some(g) = &self.grid else { return };
        let i = g.at_byte(b);
        let c = {
            let s = g.raw(i);
            let v = cells(&s, g.sep);
            v.iter().position(|x| b <= g.starts[i] as usize + x.0.end).unwrap_or(v.len().saturating_sub(1))
        };
        if let Some(n) = if self.sort.is_none() { self.order.binary_search(&(i as u32)).ok() } else { self.order.iter().position(|x| *x == i as u32) } {
            self.to = (n, c);
            self.from = self.to;
        }
        self.show = true;
    }
    /// Lugar, no texto, da célula atual.
    pub fn place(&self) -> Option<Range<usize>> {
        Some(self.grid.as_ref()?.place(*self.order.get(self.to.0)? as usize, self.to.1))
    }

    fn row(&mut self, i: u32) -> Rc<Vec<String>> {
        if self.cache.len() > 4000 {
            self.cache.clear();
        }
        let g = self.grid.clone().unwrap();
        self.cache.entry(i).or_insert_with(|| Rc::new(g.record(i as usize))).clone()
    }

    fn area(&self) -> (Cell, Cell) {
        let ((a, b), (c, d)) = (self.from, self.to);
        ((a.min(c), b.min(d)), (a.max(c), b.max(d)))
    }

    /// A seleção no formato que as planilhas entendem ao colar.
    pub fn copy(&self) -> String {
        let Some(g) = &self.grid else { return String::new() };
        let (a, b) = self.area();
        let mut o = String::new();
        for n in a.0..=b.0.min(self.order.len().saturating_sub(1)) {
            let Some(i) = self.order.get(n) else { break };
            let r = g.record(*i as usize);
            for c in a.1..=b.1 {
                if c > a.1 {
                    o.push('\t');
                }
                let s = r.get(c).map_or("", |s| s.as_str());
                if (a != b) && s.contains(['\t', '\n', '\r', '"']) {
                    o.push('"');
                    o.push_str(&s.replace('"', "\"\""));
                    o.push('"');
                } else {
                    o.push_str(s);
                }
            }
            if n < b.0 {
                o.push_str("\r\n");
            }
        }
        o
    }

    pub fn select_all(&mut self) {
        (self.from, self.to) = ((0, 0), (self.rows().saturating_sub(1), self.cols().saturating_sub(1)));
    }

    fn sum(&mut self, ctx: &egui::Context) {
        let (Some(g), Some(k)) = (self.grid.clone(), self.order_key.clone()) else { return };
        let (a, b) = self.area();
        if a == b || self.order.is_empty() {
            (self.sums, self.summing) = (None, None);
            return;
        }
        let key: SumKey = (k, a, b);
        if let Some((k, j)) = self.summing.take() {
            let mut slot = Some(j);
            match done(&mut slot) {
                Some(r) if k == key => self.sums = Some((k, r)),
                None if k == key => self.summing = Some((k, slot.unwrap())),
                _ => {}
            }
        }
        if self.summing.is_some() || self.sums.as_ref().is_some_and(|s| s.0 == key) {
            return;
        }
        let order = self.order.clone();
        let work = move |cancel: &AtomicBool| {
            let mut s = Sums { cells: (b.0 - a.0 + 1) * (b.1 - a.1 + 1), ..Default::default() };
            for n in a.0..=b.0 {
                if n % 1024 == 0 && cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let raw = g.raw(order[n] as usize);
                for (c, x) in cells(&raw, g.sep).iter().enumerate().take(b.1 + 1).skip(a.1) {
                    let v = &raw[x.0.clone()];
                    s.filled += !v.trim().is_empty() as usize;
                    if let Some(x) = matches!(g.kind(c), Kind::Number(_)).then(|| g.value(c, v)).flatten() {
                        s.numbers += 1;
                        s.sum += x;
                    }
                }
            }
            Some(s)
        };
        if b.0 - a.0 < 2000 {
            self.sums = Some((key, work(&AtomicBool::new(false))));
        } else {
            self.sums = None;
            self.summing = Some((key, Job::start(ctx, work)));
        }
    }
    /// Contas da seleção, quando há mais de uma célula.
    pub fn sums(&self) -> Option<Sums> {
        self.sums.as_ref()?.1
    }
    pub fn many(&self) -> bool {
        self.from != self.to
    }

    fn key(&mut self, key: Key, cmd: bool, ext: bool, page: usize) {
        let m = (self.rows().saturating_sub(1), self.cols().saturating_sub(1));
        let (r, c) = self.to;
        self.to = match key {
            Key::ArrowUp => (if cmd { 0 } else { r.saturating_sub(1) }, c),
            Key::ArrowDown | Key::Enter => (if cmd { m.0 } else { (r + 1).min(m.0) }, c),
            Key::ArrowLeft => (r, if cmd { 0 } else { c.saturating_sub(1) }),
            Key::ArrowRight => (r, if cmd { m.1 } else { (c + 1).min(m.1) }),
            Key::Tab => (r, if ext { c.saturating_sub(1) } else { (c + 1).min(m.1) }),
            Key::PageUp => (r.saturating_sub(page), c),
            Key::PageDown => ((r + page).min(m.0), c),
            Key::Home => (if cmd { 0 } else { r }, 0),
            Key::End => (if cmd { m.0 } else { r }, m.1),
            _ => return,
        };
        if !ext || key == Key::Tab {
            self.from = self.to;
        }
        self.show = true;
    }

    pub fn show(&mut self, ui: &mut Ui, hits: &[Range<usize>], look: &Look) -> Reply {
        let mut reply = Reply::default();
        let Some(g) = self.grid.clone() else { return reply };
        let ctx = ui.ctx().clone();
        let p = look.p;
        let (body, bold) = (font(look.size), font_semibold(look.size));
        let rh = (look.size * 1.95).round();
        let hh = rh + 4.0;
        let (rect, resp) = ui.allocate_exact_size(ui.available_size().max(vec2(60.0, 60.0)), Sense::click_and_drag());
        let digits = (g.starts.len().max(1).ilog10() + 1).max(3) as f32;
        let nw = (digits * look.size * 0.56 + 18.0).round();
        let area = Rect::from_min_max(pos2(rect.left() + nw, rect.top() + hh), pos2(rect.right() - crate::view::BAR, rect.bottom() - crate::view::BAR));
        let rows = self.rows();
        let fit = (area.height() / rh).max(1.0) as f64;

        // ---- larguras: medidas quando a coluna aparece pela primeira vez
        let head = self.has_head();
        let measure = |t: &mut Table, c: usize, max: f32| {
            let mut w = ctx.fonts_mut(|f| f.layout_no_wrap(clip(&t.title(c)), bold.clone(), p.text).size().x) + 30.0;
            let top = t.top as usize;
            let seen: Vec<u32> = t.order.iter().take(60).chain(t.order.iter().skip(top).take(60)).copied().collect();
            for i in seen {
                if let Some(s) = t.row(i).get(c) {
                    w = w.max(ctx.fonts_mut(|f| f.layout_no_wrap(clip(s), body.clone(), p.text).size().x));
                }
            }
            (w + 22.0).ceil().clamp(MIN_W, max)
        };
        let mut x = Vec::with_capacity(g.cols + 1);
        let mut at = 0.0f64;
        for c in 0..g.cols {
            x.push(at);
            let near = at < self.left + 2.0 * area.width() as f64 || c <= self.to.1;
            if self.widths[c] == 0.0 && near && !self.order.is_empty() {
                self.widths[c] = measure(self, c, MAX_W);
            }
            at += if self.widths[c] > 0.0 { self.widths[c] } else { 110.0 } as f64;
        }
        x.push(at);
        let full = at;
        let wide = area.width() as f64;

        // ---- teclado
        if !look.active {
            resp.surrender_focus();
        } else if resp.is_pointer_button_down_on() || ctx.memory(|m| m.focused().is_none()) {
            resp.request_focus();
        }
        if resp.has_focus() {
            let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: false };
            ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
            for e in ctx.input(|i| i.filtered_events(&filter)) {
                match e {
                    Event::Copy | Event::Cut => reply.copied = 1,
                    Event::Text(s) if !s.trim().is_empty() => reply.denied = true,
                    Event::Paste(_) => reply.denied = true,
                    Event::Key { key: Key::A, pressed: true, modifiers: m, .. } if m.command => self.select_all(),
                    Event::Key { key: Key::F2, pressed: true, .. } => reply.open = self.place(),
                    Event::Key { key: Key::Delete | Key::Backspace, pressed: true, .. } => reply.denied = true,
                    Event::Key { key, pressed: true, modifiers: m, .. } if !m.alt => self.key(key, m.command, m.shift, fit as usize - 1),
                    _ => {}
                }
            }
        }

        // ---- rolagem
        if ui.rect_contains_pointer(rect) {
            let (d, zoom) = ctx.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            reply.zoom = if zoom == 1.0 { 0.0 } else { zoom };
            self.left -= d.x as f64;
            self.top -= (d.y / rh) as f64;
        }
        let (max_top, max_left) = ((rows as f64 - fit).max(0.0), (full + 24.0 - wide).max(0.0));
        if std::mem::take(&mut self.show) {
            let r = self.to.0 as f64;
            if r < self.top || r + 1.0 > self.top + fit {
                let far = (r - self.top).abs() > 2.0 * fit;
                self.top = if far { r - fit / 2.0 } else if r < self.top { r } else { r + 1.0 - fit };
            }
            let c = self.to.1.min(g.cols - 1);
            if x[c] < self.left {
                self.left = x[c];
            } else if x[c + 1] > self.left + wide {
                self.left = (x[c + 1] - wide).min(x[c]);
            }
        }
        let tint = (look.muted, p.outline_soft);
        let bars = Rect::from_min_max(pos2(rect.left(), rect.top() + hh), rect.max);
        if let Some(v) = bar(ui, &mut self.grab, true, bars, self.top, max_top, fit, crate::view::BAR, tint) {
            self.top = v;
        }
        if let Some(v) = bar(ui, &mut self.grab, false, rect, self.left, max_left, wide, crate::view::BAR, tint) {
            self.left = v;
        }
        self.top = self.top.clamp(0.0, max_top);
        self.left = self.left.clamp(0.0, max_left);

        // ---- mouse
        let left_of = |t: &Table, c: usize| area.left() + (x[c] - t.left) as f32;
        let col_at = |t: &Table, q: f32| (x.partition_point(|v| *v <= (q - area.left()) as f64 + t.left)).clamp(1, g.cols) - 1;
        let row_at = |t: &Table, q: f32| (((q - area.top()) / rh) as f64 + t.top).max(0.0) as usize;
        let titles = Rect::from_min_max(pos2(area.left(), rect.top()), pos2(area.right(), area.top()));
        let numbers = Rect::from_min_max(pos2(rect.left(), area.top()), pos2(area.left(), area.bottom()));
        let (press, second, shift, pointer) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.secondary_pressed(), i.modifiers.shift, i.pointer.interact_pos()));
        let hover = pointer.filter(|_| resp.contains_pointer());
        // divisa entre colunas, para mudar a largura
        let edge = hover.filter(|q| titles.contains(*q)).and_then(|q| (0..g.cols).find(|c| (left_of(self, c + 1) - q.x).abs() < 5.0));
        if edge.is_some() || self.resizing.is_some() {
            ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        let mut sort = None;
        if let Some(q) = hover {
            let r = row_at(self, q.y).min(rows.saturating_sub(1));
            let c = col_at(self, q.x);
            if let (Some(c), true) = (edge, resp.double_clicked()) {
                self.widths[c] = measure(self, c, 900.0);
                self.resizing = None;
            } else if let (Some(c), true) = (edge, press) {
                self.resizing = Some((c, q.x - self.widths[c].max(MIN_W)));
            } else if titles.contains(q) && (q.x - area.left()) as f64 + self.left < full {
                let arrow = left_of(self, c + 1) - q.x < 28.0;
                if arrow {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                if press && arrow {
                    sort = Some(match self.sort {
                        Some((k, false)) if k == c => Some((c, true)),
                        Some((k, true)) if k == c => None,
                        _ => Some((c, false)),
                    });
                } else if press || second && !self.in_area((self.to.0, c), true) {
                    (self.from, self.to) = (if shift && press { (0, self.from.1) } else { (0, c) }, (rows.saturating_sub(1), c));
                }
            } else if numbers.contains(q) && press && r < rows {
                (self.from, self.to) = (if shift { (self.from.0, 0) } else { (r, 0) }, (r, g.cols - 1));
            } else if area.contains(q) && rows > 0 && q.y < area.top() + (rows as f64 - self.top) as f32 * rh {
                if resp.double_clicked() {
                    reply.open = self.place();
                } else if press {
                    self.to = (r, c);
                    if !shift {
                        self.from = self.to;
                    }
                    (self.drag, self.show) = (true, true);
                } else if second && !self.in_area((r, c), false) {
                    (self.from, self.to) = ((r, c), (r, c));
                }
            }
        }
        let down = ctx.input(|i| i.pointer.primary_down());
        if !down {
            (self.drag, self.resizing) = (false, None);
        }
        if let (Some(q), Some((c, from))) = (pointer, self.resizing) {
            self.widths[c] = (q.x - from).clamp(MIN_W, 2000.0);
        }
        if let (Some(q), true, true) = (pointer, self.drag, resp.dragged()) {
            let to = (row_at(self, q.y).min(rows.saturating_sub(1)), col_at(self, q.x));
            if to != self.to {
                self.to = to;
            }
            if !area.contains(q) {
                // além da borda, rola junto
                let k = |a: f32, b: f32, q: f32| if q < a { (q - a).max(-60.0) } else if q > b { (q - b).min(60.0) } else { 0.0 };
                self.top = (self.top + (k(area.top(), area.bottom(), q.y) / 60.0) as f64).clamp(0.0, max_top);
                self.left = (self.left + (k(area.left(), area.right(), q.x) / 3.0) as f64).clamp(0.0, max_left);
                ctx.request_repaint();
            }
        }

        // ---- desenho
        let base = ui.painter_at(rect);
        let grid = Stroke::new(1.0_f32, theme::mix(p.layer, p.text, if p.dark { 0.13 } else { 0.10 }));
        let clip_cells = base.with_clip_rect(area);
        let (a, b) = self.area();
        let first = self.top as usize;
        let c0 = col_at(self, area.left());
        let c1 = col_at(self, area.right());
        let mut y = area.top() - (self.top.fract()) as f32 * rh;
        let mut tip = None;
        for n in first..rows {
            if y >= area.bottom() {
                break;
            }
            let i = self.order[n];
            let row = self.row(i);
            let line = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + rh));
            let picked = (a.0..=b.0).contains(&n);
            let np = base.with_clip_rect(numbers);
            if picked {
                np.rect_filled(Rect::from_min_max(pos2(rect.left(), y), pos2(area.left(), y + rh)), 0.0, theme::mix(p.layer, p.primary, 0.14));
            }
            np.text(pos2(area.left() - 9.0, y + rh / 2.0), Align2::RIGHT_CENTER, i as usize + !head as usize, font(look.size * 0.86), if picked { p.text } else { look.muted });
            // ocorrências da busca neste registro
            let marks: Vec<Range<usize>> = if hits.is_empty() {
                vec![]
            } else {
                let r = g.range(i as usize);
                let k = hits.partition_point(|h| h.end <= r.start);
                if hits.get(k).is_some_and(|h| h.start < r.end) {
                    let s = g.raw(i as usize);
                    let near = &hits[k..];
                    cells(&s, g.sep).into_iter().map(|c| r.start + c.0.start..r.start + c.0.end).map(|c| if near.iter().take_while(|h| h.start < c.end).any(|h| h.end > c.start) { c } else { 0..0 }).collect()
                } else {
                    vec![]
                }
            };
            for c in c0..=c1 {
                let cell = Rect::from_min_max(pos2(left_of(self, c), y), pos2(left_of(self, c + 1), y + rh));
                if marks.get(c).is_some_and(|m| !m.is_empty()) {
                    clip_cells.rect_filled(cell, 0.0, look.hit);
                }
                if picked && (a.1..=b.1).contains(&c) && (a != b) {
                    clip_cells.rect_filled(cell, 0.0, look.sel);
                }
                let s = row.get(c).map_or("", |s| s.as_str());
                if !s.is_empty() {
                    let right = matches!(g.kind(c), Kind::Number(_)) && g.value(c, s).is_some();
                    let short = clip(s);
                    let galley = clip_cells.layout_no_wrap(short, body.clone(), p.text);
                    let inner = cell.shrink2(vec2(9.0, 0.0));
                    let tight = galley.size().x > inner.width() + 1.0;
                    let gx = if right && !tight { inner.right() - galley.size().x } else { inner.left() };
                    let cp = clip_cells.with_clip_rect(Rect::from_min_max(cell.min, pos2(cell.right() - 5.0, cell.bottom())).intersect(area));
                    cp.galley(pos2(gx, cell.center().y - galley.size().y / 2.0), galley, p.text);
                    if (tight || s.contains('\n') || s.chars().count() > 300) && hover.is_some_and(|q| cell.contains(q) && area.contains(q)) && !down {
                        tip = Some((s.to_string(), (n, c)));
                    }
                }
            }
            clip_cells.hline(line.x_range(), y + rh, grid);
            np.hline(rect.left()..=area.left(), y + rh, grid);
            y += rh;
        }
        let bottom = y.min(area.bottom());
        for c in c0..=c1 {
            let q = left_of(self, c + 1);
            if q > area.left() {
                clip_cells.vline(q, area.top()..=bottom, grid);
            }
        }
        base.vline(area.left(), rect.top()..=bottom, grid);
        // contorno da célula atual
        if rows > 0 && self.to.1 < g.cols {
            let (r, c) = self.to;
            let y = area.top() + ((r as f64 - self.top) as f32) * rh;
            if y > area.top() - rh && y < area.bottom() {
                let q = Rect::from_min_max(pos2(left_of(self, c), y), pos2(left_of(self, c + 1), y + rh));
                clip_cells.rect_stroke(q, 2.0, Stroke::new(2.0_f32, p.primary), egui::StrokeKind::Inside);
            }
        }
        // títulos
        let names = if head && !g.starts.is_empty() { self.row(0) } else { Rc::default() };
        let tp = base.with_clip_rect(titles);
        base.rect_filled(Rect::from_min_max(rect.min, pos2(area.right(), area.top())), CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, theme::mix(p.layer, p.primary, if p.dark { 0.16 } else { 0.09 }));
        for c in c0..=c1 {
            let cell = Rect::from_min_max(pos2(left_of(self, c), titles.top()), pos2(left_of(self, c + 1), titles.bottom()));
            let on = (a.1..=b.1).contains(&c) && rows > 0;
            let over = hover.is_some_and(|q| cell.contains(q) && titles.contains(q));
            if on || over {
                tp.rect_filled(cell, 0.0, theme::mix(p.layer, p.primary, if on { 0.24 } else { 0.18 }));
            }
            let own = names.get(c).filter(|s| !s.trim().is_empty());
            let name = own.map_or_else(|| letters(c), |s| clip(s));
            let galley = tp.layout_no_wrap(name, bold.clone(), if own.is_some() || !head { p.text } else { p.text_muted });
            let sorted = self.sort.filter(|s| s.0 == c);
            let room = if over || sorted.is_some() { 28.0 } else { 6.0 };
            let clip_to = Rect::from_min_max(cell.min, pos2(cell.right() - room, cell.bottom())).intersect(titles);
            tp.with_clip_rect(clip_to).galley(pos2(cell.left() + 9.0, cell.center().y - galley.size().y / 2.0), galley, p.text);
            if over || sorted.is_some() {
                let icon = match sorted {
                    Some((_, false)) => icons::ARROW_UP,
                    Some((_, true)) => icons::ARROW_DOWN,
                    None => icons::ARROWS_DOWN_UP,
                };
                tp.text(pos2(cell.right() - 16.0, cell.center().y), Align2::CENTER_CENTER, icon, font(look.size), if sorted.is_some() { p.primary } else { p.text_muted });
            }
            tp.vline(cell.right(), titles.y_range(), grid);
        }

        // ---- menu e dica
        let title = self.title(self.to.1);
        resp.context_menu(|ui| {
            use widgets::menu_item_enabled as item;
            if item(ui, icons::COPY, "Copiar", rows > 0).clicked() {
                reply.copied = 1;
                ui.close();
            }
            if item(ui, icons::FILE_CODE, "Ver esta célula no texto", rows > 0).clicked() {
                reply.open = self.place();
                ui.close();
            }
            ui.separator();
            let c = self.to.1;
            let name = if title.chars().count() > 24 { format!("{}…", title.chars().take(24).collect::<String>()) } else { title.clone() };
            for (icon, label, s) in [(icons::ARROW_UP, format!("Ordenar \"{name}\": crescente"), Some((c, false))), (icons::ARROW_DOWN, format!("Ordenar \"{name}\": decrescente"), Some((c, true))), (icons::ARROW_COUNTER_CLOCKWISE, "Ordem do arquivo".into(), None)] {
                if item(ui, icon, &label, self.sort != s).clicked() {
                    sort = Some(s);
                    ui.close();
                }
            }
        });
        if let Some(s) = sort {
            self.sort = s;
        }
        if let Some((s, at)) = tip {
            let long = s.chars().count() > 2000;
            let s: String = s.chars().take(2000).chain(long.then_some('…')).collect();
            egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), resp.id.with(at), egui::PopupAnchor::Pointer).gap(14.0).show(|ui| {
                ui.set_max_width(460.0);
                ui.label(s);
            });
        }
        if reply.copied > 0 {
            let (a, b) = self.area();
            reply.copied = (b.0 - a.0 + 1) * (b.1 - a.1 + 1);
            ctx.copy_text(self.copy());
        }
        let now = self.order.get(self.to.0).copied().map(|i| self.row(i));
        resp.widget_info(|| {
            let v = now.as_ref().and_then(|r| r.get(self.to.1).cloned()).unwrap_or_default();
            egui::WidgetInfo { label: Some(format!("Tabela, linha {}, {title}", self.to.0 + 1)), current_text_value: Some(v), ..egui::WidgetInfo::new(egui::WidgetType::Other) }
        });
        reply
    }

    fn in_area(&self, c: Cell, col: bool) -> bool {
        let (a, b) = self.area();
        (a.1..=b.1).contains(&c.1) && if col { a.0 == 0 && b.0 + 1 == self.rows() } else { (a.0..=b.0).contains(&c.0) }
    }
}

/// Texto de uma célula numa linha só e sem exageros.
fn clip(s: &str) -> String {
    s.chars().take(300).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// A, B… Z, AA, como nas planilhas.
pub fn letters(mut c: usize) -> String {
    let mut v = Vec::new();
    loop {
        v.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    v.reverse();
    String::from_utf8(v).unwrap()
}

/// Número como se escreve aqui: ponto no milhar, vírgula no decimal.
pub fn br(x: f64) -> String {
    let s = format!("{:.6}", x.abs());
    let (i, f) = s.split_once('.').unwrap();
    let f = f.trim_end_matches('0');
    let mut o = if x < 0.0 && (i != "0" || !f.is_empty()) { "-".to_string() } else { String::new() };
    for (k, c) in i.chars().enumerate() {
        if k > 0 && (i.len() - k) % 3 == 0 {
            o.push('.');
        }
        o.push(c);
    }
    if !f.is_empty() {
        o.push(',');
        o.push_str(f);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(s: &str, sep: u8) -> Grid {
        Grid::build(&Rope::from_str(s), sep, usize::MAX, &AtomicBool::new(false)).unwrap()
    }
    fn all(g: &Grid) -> Vec<Vec<String>> {
        (0..g.starts.len()).map(|i| g.record(i)).collect()
    }

    #[test]
    fn records_and_quotes() {
        let g = grid("a,b,c\r\n1,\"x, \"\"y\"\"\r\nz\",3\r\n,,\r\n\"\",\"q\"\n", b',');
        assert_eq!(all(&g), [vec!["a", "b", "c"], vec!["1", "x, \"y\"\r\nz", "3"], vec!["", "", ""], vec!["", "q"]]);
        // aspas no meio não valem; aspas que nunca fecham não engolem o arquivo
        assert_eq!(all(&grid("5\" tubo,2\n\"solta,3\nfim,4\n", b',')), [vec!["5\" tubo", "2"], vec!["\"solta", "3"], vec!["fim", "4"]]);
        assert_eq!(all(&grid("\"a\"b,c\n\"d\",e", b',')), [vec!["\"a\"b", "c"], vec!["d", "e"]]);
        assert_eq!(all(&grid("sep=;\na;b\n", b';')), [vec!["a", "b"]]);
        assert_eq!(grid("", b',').starts.len(), 0);
        assert_eq!(all(&grid("\n\na", b',')), [vec![""], vec![""], vec!["a"]]);
        assert_eq!(all(&grid("a\rb\r\nc", b',')), [vec!["a"], vec!["b"], vec!["c"]]);
    }

    #[test]
    fn random_tables_come_back() {
        let mut x = 99u32;
        let mut r = |n: u32| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) % n
        };
        for sep in [',', ';', '\t', '|'] {
            for _ in 0..200 {
                let want: Vec<Vec<String>> = (0..1 + r(12)).map(|_| (0..1 + r(5)).map(|_| (0..r(6)).map(|_| ['a', 'ç', '"', sep, '\n', '\r', ' ', '1'][r(8) as usize]).collect()).collect()).collect();
                let eol = ["\n", "\r\n"][r(2) as usize];
                let s: String = want.iter().map(|l: &Vec<String>| l.iter().map(|c| if c.contains(['"', sep, '\n', '\r']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }).collect::<Vec<_>>().join(&sep.to_string()) + eol).collect();
                assert_eq!(all(&grid(&s, sep as u8)), want, "{s:?}");
            }
        }
    }

    #[test]
    fn finds_the_separator() {
        for (s, sep) in [
            ("nome;valor\nana;1,5\nzé;2,75\n", Some(b';')),
            ("nome,valor\nana,1.5\n", Some(b',')),
            ("a\tb, c\n1\t2, 3\n", Some(b'\t')),
            ("a|b\n1|2\n", Some(b'|')),
            ("1,5;2,5;x\n2,1;3,7;y\n", Some(b';')),
            ("x,\"a;b;c\"\ny,\"d;e;f\"\n", Some(b',')),
            ("sep=|\na;b|c;d\n", Some(b'|')),
            ("só um texto comum\ncom duas linhas\n", None),
        ] {
            assert_eq!(sniff(&Rope::from_str(s), "x.csv"), sep, "{s}");
        }
    }

    #[test]
    fn numbers_and_dates() {
        for (s, comma, v) in [
            ("1.234,56", true, Some(1234.56)),
            ("1,234.56", false, Some(1234.56)),
            ("R$ 1.000", true, Some(1000.0)),
            ("-R$ 5,5", true, Some(-5.5)),
            ("(12)", true, Some(-12.0)),
            ("12%", true, Some(12.0)),
            ("1.5e3", false, Some(1500.0)),
            ("1e3", false, Some(1000.0)),
            ("1.23", true, None),
            ("12,34,56", false, None),
            ("abc", true, None),
            ("12a", true, None),
            ("", true, None),
            (".", false, None),
        ] {
            assert_eq!(number(s, comma), v, "{s}");
        }
        let v: Vec<f64> = ["31/12/2023", "01/01/2024 08:30", "01/01/2024 9:00", "02/01/2024"].iter().map(|s| date(s, false).unwrap()).collect();
        assert!(v.windows(2).all(|w| w[0] < w[1]), "{v:?}");
        assert!(date("2024-02-10T10:00:00Z", false).unwrap() > date("2024-02-10", false).unwrap());
        assert!(date("10.5", false).is_none() && date("192.168.0.1", false).is_none() && date("40/13/2020", false).is_none());
        assert_eq!(kind_of(&["1,5", "2", ""], false), Kind::Number(true));
        assert_eq!(kind_of(&["1.234", "2.000"], true), Kind::Number(true));
        assert_eq!(kind_of(&["1.234", "2.000"], false), Kind::Number(false));
        assert_eq!(kind_of(&["00123", "04567"], false), Kind::Text);
        assert_eq!(kind_of(&["01/02/2024", "13/02/2024"], false), Kind::Date(false));
        assert_eq!(kind_of(&["01/02/2024", "02/13/2024"], false), Kind::Date(true));
        assert_eq!([br(1234567.5), br(-0.25), br(3.0), br(-0.0)], ["1.234.567,5", "-0,25", "3", "0"]);
        assert_eq!([letters(0), letters(25), letters(26), letters(701), letters(702)], ["A", "Z", "AA", "ZZ", "AAA"]);
    }

    #[test]
    fn sorts_and_filters() {
        let g = grid("nome;valor;data\nÉrica;10;02/01/2024\nana;9;15/12/2023\nBia;;01/02/2024\ncaio;1.000;\n", b';');
        assert!(g.head);
        let c = AtomicBool::new(false);
        let o = |s, f: Option<&(Query, bool)>| g.order(true, s, f, &c).unwrap();
        assert_eq!(o(None, None), [1, 2, 3, 4]);
        assert_eq!(o(Some((0, false)), None), [2, 3, 4, 1]);
        assert_eq!(o(Some((1, false)), None), [2, 1, 4, 3]);
        assert_eq!(o(Some((1, true)), None), [4, 1, 2, 3]);
        assert_eq!(o(Some((2, false)), None), [2, 1, 3, 4]);
        let q = Query { text: "a;".into(), ..Default::default() };
        assert_eq!(o(None, Some(&(q.clone(), false))), [1, 2, 3]);
        assert_eq!(o(Some((0, true)), Some(&(q, true))), [4]);
    }

    #[test]
    fn copies_for_spreadsheets() {
        let ctx = egui::Context::default();
        let mut t = Table::default();
        let r = Rope::from_str("a,b\n1,\"x\ny\"\n2,z\n");
        t.sync(&ctx, &r, 5, "x.csv");
        assert_eq!((t.rows(), t.cols(), t.total()), (2, 2, 2));
        (t.from, t.to) = ((0, 0), (1, 1));
        assert_eq!(t.copy(), "1\t\"x\ny\"\r\n2\tz");
        t.sync(&ctx, &r, 5, "x.csv");
        assert_eq!(t.sums().unwrap(), Sums { cells: 4, filled: 4, numbers: 2, sum: 3.0 });
        (t.from, t.to) = ((0, 1), (0, 1));
        assert_eq!(t.copy(), "x\ny");
        assert_eq!(r.byte_slice(t.place().unwrap()), "x\ny");
        // a posição vai e volta entre texto e tabela
        t.reveal(r.to_string().find('z').unwrap());
        t.sync(&ctx, &r, 5, "x.csv");
        assert_eq!(t.to, (1, 1));
    }
}
