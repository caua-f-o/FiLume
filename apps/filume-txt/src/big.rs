//! Arquivos grandes demais para a memória: uma janela de alguns megabytes
//! corre pelo arquivo conforme a tela anda. As posições são guardadas em bytes
//! do arquivo; os números de linha vêm de uma contagem feita em segundo plano.

use crate::doc;
use crate::search::Query;
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use regex::Regex;
use ropey::Rope;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

const WIN: u64 = 16 << 20;
/// Marcos da contagem de linhas.
const STEP: u64 = 256 << 10;
const BLOCK: usize = 4 << 20;
/// Uma linha marcada a cada tantas dentro da janela.
const EVERY: usize = 256;

/// O arquivo e como lê-lo.
#[derive(Clone, Debug, PartialEq)]
pub struct Src {
    pub path: PathBuf,
    pub enc: &'static Encoding,
    pub bom: u64,
    /// Codificação pedida pela pessoa: não adivinhar outra.
    pub forced: bool,
    pub win: u64,
}

/// Tamanho da janela para um limite de "arquivo grande".
pub fn window_for(limit: u64) -> u64 {
    WIN.min(limit)
}

impl Src {
    fn unit(&self) -> usize {
        if self.enc == UTF_16LE || self.enc == UTF_16BE { 2 } else { 1 }
    }
    fn wide(&self) -> Option<bool> {
        (self.unit() == 2).then(|| self.enc == UTF_16BE)
    }
    /// Bytes em texto. Um trecho que não é UTF-8 sai pela codificação deduzida ali.
    pub fn decode(&self, b: &[u8]) -> String {
        if self.enc == UTF_8 {
            match std::str::from_utf8(b) {
                Ok(s) => return s.to_string(),
                Err(e) if !self.forced && e.error_len().is_some() => return doc::guess(b).decode_without_bom_handling(b).0.into_owned(),
                _ => {}
            }
        }
        self.enc.decode_without_bom_handling(b).0.into_owned()
    }
    /// Onde dá para cortar sem partir um caractere, a partir de `i`.
    fn char_edge(&self, b: &[u8], mut i: usize) -> usize {
        if let Some(be) = self.wide() {
            i -= i % 2;
            let low = b.get(i..i + 2).is_some_and(|c| c[if be { 0 } else { 1 }] & 0xFC == 0xDC);
            return if low { i + 2 } else { i };
        }
        if self.enc == UTF_8 {
            for _ in 0..3 {
                if b.get(i).is_some_and(|c| c & 0xC0 == 0x80) {
                    i += 1;
                }
            }
        }
        i.min(b.len())
    }
}

pub fn read_at(f: &mut File, at: u64, n: usize) -> io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut v = Vec::with_capacity(n.min(BLOCK * 8));
    f.take(n as u64).read_to_end(&mut v)?;
    Ok(v)
}

/// Começos de linha em `(0, n]`. `b` pode ter um caractere além de `n`, para
/// saber se um CR no fim faz par com LF. `hit` devolve `false` para parar.
fn starts(b: &[u8], n: usize, wide: Option<bool>, mut hit: impl FnMut(usize) -> bool) {
    match wide {
        None => {
            for (i, c) in b[..n.min(b.len())].iter().enumerate() {
                if *c <= 13 && (*c == b'\n' || *c == b'\r' && b.get(i + 1) != Some(&b'\n')) && !hit(i + 1) {
                    return;
                }
            }
        }
        Some(be) => {
            let at = |i: usize| b.get(i..i + 2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
            for i in (0..n.min(b.len()) & !1).step_by(2) {
                let c = at(i);
                if (c == Some(10) || c == Some(13) && at(i + 2) != Some(10)) && !hit(i + 2) {
                    return;
                }
            }
        }
    }
}

fn count(b: &[u8], n: usize, wide: Option<bool>) -> u64 {
    let n = n.min(b.len());
    if wide.is_some() || n == 0 {
        let mut k = 0;
        starts(b, n, wide, |_| {
            k += 1;
            true
        });
        return k;
    }
    // em lotes de 255 para o compilador usar as instruções vetoriais
    let mut k = 0u64;
    let m = n - 1;
    let mut i = 0;
    while i < m {
        let e = (i + 255).min(m);
        let s: u8 = b[i..e].iter().zip(&b[i + 1..e + 1]).fold(0u8, |s, (c, d)| s + ((*c == b'\n') | ((*c == b'\r') & (*d != b'\n'))) as u8);
        k += s as u64;
        i = e;
    }
    k + (b[m] == b'\n' || b[m] == b'\r' && b.get(n) != Some(&b'\n')) as u64
}

// ---------------------------------------------------------------- linhas do arquivo

/// Quantas linhas começam até cada marco.
#[derive(Default)]
pub struct Index {
    marks: Mutex<Vec<u64>>,
    /// (tamanho contado, linhas).
    total: Mutex<Option<(u64, u64)>>,
    cancel: AtomicBool,
    busy: AtomicBool,
}

impl Index {
    /// Conta (ou continua a contar) até `size`.
    fn run(self: &Arc<Self>, src: &Src, size: u64, ctx: &egui::Context) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (me, src, ctx) = (self.clone(), src.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = me.scan(&src, size, &|| ctx.request_repaint());
            me.busy.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }
    fn scan(&self, src: &Src, size: u64, wake: &dyn Fn()) -> io::Result<()> {
        let mut f = File::open(&src.path)?;
        let (mut k, mut n) = {
            let mut m = self.marks.lock().unwrap();
            if m.is_empty() {
                m.push(0);
            }
            (m.len() as u64 - 1, *m.last().unwrap())
        };
        let per = BLOCK as u64 / STEP;
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let at = k * STEP;
            let b = read_at(&mut f, at, BLOCK + 2)?;
            // um marco só vale com o caractere seguinte à vista
            let mut done = 0;
            let mut new = Vec::new();
            while done < per && ((done + 1) * STEP + 2) as usize <= b.len() {
                let a = (done * STEP) as usize;
                n += count(&b[a..], STEP as usize, src.wide());
                new.push(n);
                done += 1;
            }
            self.marks.lock().unwrap().extend(new);
            k += done;
            if done < per {
                let a = (done * STEP) as usize;
                let rest = &b[a..];
                let end = at + b.len() as u64;
                *self.total.lock().unwrap() = Some((end.min(size.max(end)), n + count(rest, rest.len(), src.wide())));
                return Ok(());
            }
            if k % (16 * per) == 0 {
                wake();
            }
        }
    }
    /// Número (de 0) da linha que contém o byte `at`.
    pub fn line_at(&self, src: &Src, at: u64) -> Option<u64> {
        let k = at / STEP;
        let n = *self.marks.lock().unwrap().get(k as usize)?;
        let n0 = (at - k * STEP) as usize;
        if n0 == 0 {
            return Some(n);
        }
        let b = read_at(&mut File::open(&src.path).ok()?, k * STEP, n0 + 2).ok()?;
        Some(n + count(&b, n0, src.wide()))
    }
    /// Começo da linha `n` (de 0).
    pub fn offset(&self, src: &Src, n: u64) -> Option<u64> {
        if n == 0 {
            return Some(src.bom);
        }
        let (k, before) = {
            let m = self.marks.lock().unwrap();
            let k = m.partition_point(|x| *x < n).checked_sub(1)?;
            if k + 1 == m.len() && self.total.lock().unwrap().is_none_or(|t| t.1 < n) {
                return None;
            }
            (k as u64, m[k])
        };
        let b = read_at(&mut File::open(&src.path).ok()?, k * STEP, STEP as usize + 2).ok()?;
        let (mut left, mut at) = (n - before, None);
        starts(&b, b.len().min(STEP as usize + 2), src.wide(), |p| {
            left -= 1;
            at = Some(k * STEP + p as u64);
            left > 0
        });
        at
    }
    /// Total de linhas, quando a contagem terminou.
    pub fn lines(&self) -> Option<u64> {
        self.total.lock().unwrap().map(|t| t.1 + 1)
    }
}

// ---------------------------------------------------------------- a janela

/// Trecho do arquivo que está na memória.
pub struct Part {
    pub a: u64,
    pub b: u64,
    pub text: Rope,
    raw: Vec<u8>,
    /// Começo de uma linha a cada `EVERY`.
    marks: Vec<u32>,
    wide: Option<bool>,
}

/// Lugar no arquivo: começo de uma linha e bytes de texto depois dele.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug, Default)]
pub struct Pos {
    pub off: u64,
    pub col: usize,
}

/// Lê a janela em volta do byte `around`.
pub fn load(src: &Src, around: u64) -> io::Result<(Part, u64)> {
    let mut f = File::open(&src.path)?;
    let size = f.metadata()?.len();
    let quarter = (src.win / 4) as usize;
    let c = around.min(size).saturating_sub(src.win / 2).min(size.saturating_sub(src.win * 3 / 4));
    let (a, mut raw) = if c <= src.bom {
        (src.bom, read_at(&mut f, src.bom, src.win as usize + 4)?)
    } else {
        // começa numa linha; se ela for gigante, num caractere
        let c = c - c % 2;
        let mut v = read_at(&mut f, c, quarter + src.win as usize + 4)?;
        let mut cut = None;
        starts(&v, quarter, src.wide(), |p| {
            cut = Some(p);
            false
        });
        let cut = cut.unwrap_or_else(|| src.char_edge(&v, 0));
        v.drain(..cut);
        (c + cut as u64, v)
    };
    let win = src.win as usize;
    if a + (raw.len() as u64) < size || raw.len() > win {
        let mut last = 0;
        starts(&raw, win.min(raw.len()), src.wide(), |p| {
            last = p;
            true
        });
        let end = if last > win * 3 / 4 { last } else { src.char_edge(&raw, win.min(raw.len())) };
        raw.truncate(end);
    }
    let mut marks = vec![0];
    let mut n = 0;
    starts(&raw, raw.len(), src.wide(), |p| {
        n += 1;
        if n % EVERY == 0 {
            marks.push(p as u32);
        }
        true
    });
    let text = Rope::from_str(&src.decode(&raw));
    Ok((Part { a, b: a + raw.len() as u64, text, raw, marks, wide: src.wide() }, size))
}

impl Part {
    /// Onde a linha `l` da janela começa no arquivo.
    fn line_off(&self, l: usize) -> u64 {
        let k = (l / EVERY).min(self.marks.len() - 1);
        let from = self.marks[k] as usize;
        let (mut left, mut at) = (l - k * EVERY, from);
        if left > 0 {
            starts(&self.raw[from..], self.raw.len() - from, self.wide, |p| {
                left -= 1;
                at = from + p;
                left > 0
            });
        }
        self.a + at as u64
    }
    pub fn pos(&self, ch: usize) -> Pos {
        let ch = ch.min(self.text.len_chars());
        let l = self.text.char_to_line(ch);
        Pos { off: self.line_off(l), col: self.text.char_to_byte(ch) - self.text.line_to_byte(l) }
    }
    /// Lugar do byte `b` do arquivo: o começo da linha dele.
    pub fn pos_of(&self, b: u64) -> Pos {
        let to = (b.clamp(self.a, self.b) - self.a) as usize;
        let k = self.marks.partition_point(|m| *m as usize <= to) - 1;
        let from = self.marks[k] as usize;
        let mut start = from;
        starts(&self.raw[from..], to - from, self.wide, |p| {
            start = from + p;
            true
        });
        // numa linha gigante, a coluna também conta
        Pos { off: self.a + start as u64, col: if to - start > 4096 { to - start } else { 0 } }
    }
    /// Caractere da janela em `p`; fora dela, a ponta mais próxima.
    pub fn char_of(&self, p: Pos) -> usize {
        if p.off > self.b {
            return self.text.len_chars();
        }
        let Some(to) = p.off.checked_sub(self.a) else {
            // antes da janela, a não ser que ela comece no meio desta linha
            let col = p.col.saturating_sub((self.a - p.off) as usize);
            return if col == 0 { 0 } else { self.in_line(0, col) };
        };
        let to = to as usize;
        let k = self.marks.partition_point(|m| *m as usize <= to) - 1;
        let from = self.marks[k] as usize;
        let (mut l, mut start) = (k * EVERY, from);
        starts(&self.raw[from..], to - from, self.wide, |p| {
            l += 1;
            start = from + p;
            true
        });
        self.in_line(l, p.col + to - start)
    }
    fn in_line(&self, l: usize, col: usize) -> usize {
        let l = l.min(self.text.len_lines() - 1);
        let a = self.text.line_to_byte(l);
        let end = if l + 1 < self.text.len_lines() { self.text.line_to_byte(l + 1) } else { self.text.len_bytes() };
        self.text.byte_to_char((a + col).min(end))
    }
}

/// O que fazer quando a janela chegar.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Then {
    /// Nada muda na tela.
    Keep,
    /// Este byte no alto da tela.
    Top(u64),
    /// Seleciona e mostra.
    Select(Pos, usize),
    End,
}

pub struct Big {
    pub src: Src,
    pub size: u64,
    pub part: Part,
    pub index: Arc<Index>,
    first: Option<u64>,
    rx: Option<Receiver<io::Result<(Part, u64)>>>,
    then: Then,
    next: Option<(u64, Then)>,
}

impl Drop for Big {
    fn drop(&mut self) {
        self.index.cancel.store(true, Ordering::Relaxed);
    }
}

impl Big {
    pub fn new(src: Src, part: Part, size: u64) -> Big {
        Big { src, size, part, index: Arc::default(), first: None, rx: None, then: Then::Keep, next: None }
    }
    /// Continua a contagem das linhas, se faltar.
    pub fn count(&self, ctx: &egui::Context) {
        if self.index.total.lock().unwrap().is_none_or(|t| t.0 < self.size) {
            self.index.run(&self.src, self.size, ctx);
        }
    }
    /// Número (de 0) da primeira linha da janela.
    pub fn first(&mut self) -> Option<u64> {
        if self.first.is_none() {
            self.first = self.index.line_at(&self.src, self.part.a);
        }
        self.first
    }
    pub fn go(&mut self, ctx: &egui::Context, around: u64, then: Then) {
        if self.rx.is_some() {
            // só o pedido mais novo espera; manter o lugar não apaga um salto
            if then != Then::Keep || self.next.is_none_or(|n| n.1 == Then::Keep) {
                self.next = Some((around, then));
            }
            return;
        }
        let (tx, rx) = channel();
        let (src, ctx) = (self.src.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(load(&src, around));
            ctx.request_repaint();
        });
        (self.rx, self.then) = (Some(rx), then);
    }
    /// Lugar do byte `b`, contado do começo do trecho atual.
    pub fn src_pos(&self, b: u64) -> Pos {
        self.part.pos_of(b)
    }
    pub fn waiting(&self) -> bool {
        self.rx.is_some()
    }
    /// Janela nova, se chegou. Quem chama troca `part` com `put`.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(Part, Then), String>> {
        let r = match self.rx.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return None,
            Err(_) => Err(io::Error::other("a leitura foi interrompida")),
        };
        self.rx = None;
        let mut then = self.then;
        if let Some((at, t)) = self.next.take() {
            if t != Then::Keep {
                self.go(ctx, at, t);
                then = Then::Keep;
            }
        }
        Some(match r {
            Ok((p, size)) => {
                self.size = self.size.max(size);
                Ok((p, then))
            }
            Err(e) => Err(e.to_string()),
        })
    }
    pub fn put(&mut self, p: Part) -> Part {
        self.first = None;
        std::mem::replace(&mut self.part, p)
    }
}

// ---------------------------------------------------------------- blocos do arquivo inteiro

/// Percorre o arquivo em blocos que terminam em fim de linha:
/// (posição, bytes, texto). `f` devolve `false` para parar. Devolve até onde foi.
pub fn blocks(src: &Src, from: u64, to: u64, cancel: &AtomicBool, f: &mut dyn FnMut(u64, &[u8], &str) -> bool) -> io::Result<u64> {
    let mut file = File::open(&src.path)?;
    let mut at = from.max(src.bom);
    let mut size = BLOCK;
    while at < to && !cancel.load(Ordering::Relaxed) {
        let want = ((to - at) as usize).min(size);
        let mut b = read_at(&mut file, at, want + 2)?;
        if b.is_empty() {
            break;
        }
        let mut end = want.min(b.len());
        if at + (end as u64) < to {
            let mut last = 0;
            starts(&b, end, src.wide(), |p| {
                last = p;
                true
            });
            if last == 0 && size < 64 << 20 {
                size *= 2; // linha maior que o bloco
                continue;
            }
            end = if last == 0 { src.char_edge(&b, end) } else { last };
        }
        b.truncate(end);
        if !f(at, &b, &src.decode(&b)) {
            return Ok(at);
        }
        at += end as u64;
        size = BLOCK;
    }
    Ok(at)
}

/// Acompanha, nos bytes, a linha que está sendo vista no texto de um bloco.
pub struct Twin<'a> {
    raw: &'a [u8],
    text: &'a str,
    wide: Option<bool>,
    /// Começo da linha atual nos bytes e no texto.
    pub at: (usize, usize),
    pub line: u64,
}

impl<'a> Twin<'a> {
    pub fn new(src: &Src, raw: &'a [u8], text: &'a str) -> Twin<'a> {
        Twin { raw, text, wide: src.wide(), at: (0, 0), line: 0 }
    }
    /// Vai até a linha que contém o byte `to` do texto.
    pub fn seek(&mut self, to: usize) {
        let t = self.text.as_bytes();
        let (mut n, mut last) = (0u64, self.at.1);
        starts(&t[last..], t.len() - last, None, |p| {
            if self.at.1 + p > to {
                return false;
            }
            n += 1;
            last = self.at.1 + p;
            true
        });
        if n == 0 {
            return;
        }
        self.line += n;
        let (from, mut raw) = (self.at.0, 0);
        starts(&self.raw[from..], self.raw.len() - from, self.wide, |p| {
            n -= 1;
            raw = p;
            n > 0
        });
        self.at = (from + raw, last);
    }
}

// ---------------------------------------------------------------- localizar no arquivo inteiro

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Hit {
    pub pos: Pos,
    pub len: usize,
}

/// Busca no arquivo todo; os resultados aparecem enquanto ela anda.
pub struct Hunt {
    pub q: Query,
    pub tab: u64,
    pub hits: Vec<Hit>,
    pub done: bool,
    upto: u64,
    rx: Receiver<(Vec<Hit>, u64, bool)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Hunt {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Hunt {
    pub fn start(ctx: &egui::Context, tab: u64, src: &Src, from: u64, size: u64, q: &Query, re: Regex) -> Hunt {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (c, src, ctx) = (cancel.clone(), src.clone(), ctx.clone());
        std::thread::spawn(move || {
            // digitando rápido, só a última chega a rodar
            std::thread::sleep(std::time::Duration::from_millis(80));
            let mut n = 0;
            let r = blocks(&src, from, size, &c, &mut |at, raw, text| {
                let v = hits_in(&src, &re, at, raw, text, crate::search::MAX_HITS - n);
                n += v.len();
                let ok = tx.send((v, at + raw.len() as u64, false)).is_ok();
                ctx.request_repaint();
                ok && n < crate::search::MAX_HITS
            });
            let _ = tx.send((vec![], r.unwrap_or(size), true));
            ctx.request_repaint();
        });
        Hunt { q: q.clone(), tab, hits: vec![], done: false, upto: from, rx, cancel }
    }
    pub fn poll(&mut self) {
        while let Ok((v, upto, done)) = self.rx.try_recv() {
            self.hits.extend(v);
            self.upto = self.upto.max(upto);
            self.done |= done;
        }
    }
    /// O arquivo cresceu: procura só no que falta.
    pub fn grow(&mut self, ctx: &egui::Context, src: &Src, size: u64) {
        if !self.done || size <= self.upto || self.hits.len() >= crate::search::MAX_HITS {
            return;
        }
        let Ok(re) = self.q.compile() else { return };
        // a última linha podia estar incompleta
        let from = self.hits.pop_if(|h| h.pos.off + (h.pos.col + h.len) as u64 >= self.upto).map_or(self.upto, |h| h.pos.off);
        self.hits.retain(|h| h.pos.off < from);
        let old = std::mem::take(&mut self.hits);
        *self = Hunt::start(ctx, self.tab, src, from, size, &self.q.clone(), re);
        self.hits = old;
    }
    /// Índice do próximo resultado a partir de `p`; `None` se ainda não dá para saber.
    pub fn next(&self, p: Pos, back: bool) -> Option<usize> {
        if self.hits.is_empty() {
            return None;
        }
        if back {
            let n = self.hits.partition_point(|h| h.pos < p);
            return if n > 0 { Some(n - 1) } else { self.done.then(|| self.hits.len() - 1) };
        }
        let n = self.hits.partition_point(|h| h.pos < p);
        if n < self.hits.len() { Some(n) } else { self.done.then_some(0) }
    }
    pub fn at(&self, p: Pos, len: usize) -> Option<usize> {
        let n = self.hits.partition_point(|h| h.pos < p);
        self.hits.get(n).filter(|h| h.pos == p && h.len == len).map(|_| n)
    }
}

fn hits_in(src: &Src, re: &Regex, at: u64, raw: &[u8], text: &str, max: usize) -> Vec<Hit> {
    let mut tw = Twin::new(src, raw, text);
    re.find_iter(text)
        .filter(|m| !m.is_empty())
        .take(max)
        .map(|m| {
            tw.seek(m.start());
            Hit { pos: Pos { off: at + tw.at.0 as u64, col: m.start() - tw.at.1 }, len: m.len() }
        })
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn file(name: &str, data: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("fitxt-big-{}-{name}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        p
    }
    pub fn src(p: PathBuf, enc: &'static Encoding, win: u64) -> Src {
        Src { path: p, enc, bom: 0, forced: false, win }
    }
    pub fn sample() -> String {
        let mut x = 7u32;
        (0..30_000)
            .map(|i| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                format!("{i} ação {}{}", "é".repeat((x >> 16) as usize % 60), ["\n", "\r\n", "\r", "\n\n"][(x >> 8) as usize % 4])
            })
            .collect()
    }
    fn encodings(t: &str) -> [(&'static Encoding, Vec<u8>); 4] {
        [
            (UTF_8, t.as_bytes().to_vec()),
            (encoding_rs::WINDOWS_1252, encoding_rs::WINDOWS_1252.encode(t).0.into_owned()),
            (UTF_16LE, t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()),
            (UTF_16BE, t.encode_utf16().flat_map(|c| c.to_be_bytes()).collect()),
        ]
    }

    #[test]
    fn windows_agree_with_whole_text() {
        let t = sample();
        let r = Rope::from_str(&t);
        for (enc, data) in encodings(&t) {
            let s = src(file(&format!("jan-{}", enc.name()), &data), enc, 64 << 10);
            let ix = Index::default();
            ix.scan(&s, data.len() as u64, &|| ()).unwrap();
            assert_eq!(ix.lines(), Some(r.len_lines() as u64), "{}", enc.name());
            for k in 0..60 {
                let around = data.len() as u64 * k / 59;
                let (p, size) = load(&s, around).unwrap();
                assert_eq!(size, data.len() as u64);
                assert!(p.a <= around && around <= p.b, "{} {k}: {} {around} {}", enc.name(), p.a, p.b);
                let first = ix.line_at(&s, p.a).unwrap() as usize;
                assert_eq!(ix.offset(&s, first as u64), Some(p.a));
                let n = p.text.len_lines() - 1;
                for l in [0, n / 3, n / 2, n - 1] {
                    assert_eq!(p.text.line(l), r.line(first + l));
                    let c = p.text.line_to_char(l) + 2.min(p.text.line(l).len_chars() - 1);
                    let pos = p.pos(c);
                    assert_eq!(p.char_of(pos), c);
                    assert_eq!(ix.line_at(&s, pos.off), Some((first + p.text.char_to_line(c)) as u64));
                    // o mesmo lugar visto por uma janela vizinha
                    let (q, _) = load(&s, pos.off).unwrap();
                    assert_eq!(q.text.line(q.text.char_to_line(q.char_of(pos))), p.text.line(p.text.char_to_line(c)));
                }
            }
            std::fs::remove_file(&s.path).unwrap();
        }
    }

    #[test]
    fn one_endless_line() {
        let t = "ação漢".repeat(60_000);
        for (enc, data) in [(UTF_8, t.as_bytes().to_vec()), (UTF_16LE, t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect())] {
            let s = src(file(&format!("sem-fim-{}", enc.name()), &data), enc, 64 << 10);
            for k in 0..40 {
                let (p, size) = load(&s, data.len() as u64 * k / 39).unwrap();
                assert!(!p.text.to_string().contains('\u{fffd}'), "{} {k}", enc.name());
                assert!(p.b - p.a >= 40 << 10 && p.b <= size);
                if enc == UTF_8 {
                    let c = p.text.len_chars() / 2;
                    let (q, _) = load(&s, p.a + p.text.char_to_byte(c) as u64).unwrap();
                    let d = q.char_of(p.pos(c));
                    assert_eq!(p.a + p.text.char_to_byte(c) as u64, q.a + q.text.char_to_byte(d) as u64);
                }
            }
            std::fs::remove_file(&s.path).unwrap();
        }
    }

    #[test]
    fn hunting_matches_plain_search() {
        // passa de um bloco, com quebras de todo tipo
        let t = sample().repeat(6);
        let q = Query { text: r"99 ação é+".into(), regex: true, ..Default::default() };
        let re = q.compile().unwrap();
        let want: Vec<&str> = re.find_iter(&t).map(|m| m.as_str()).collect();
        for (enc, data) in encodings(&t) {
            let s = src(file(&format!("busca-{}", enc.name()), &data), enc, 64 << 10);
            let mut v = Vec::new();
            blocks(&s, 0, data.len() as u64, &AtomicBool::new(false), &mut |at, raw, text| {
                v.extend(hits_in(&s, &re, at, raw, text, usize::MAX));
                true
            })
            .unwrap();
            assert_eq!(v.len(), want.len());
            for (h, w) in v.iter().zip(&want).step_by(97) {
                let (p, _) = load(&s, h.pos.off).unwrap();
                let c = p.char_of(h.pos);
                assert_eq!(p.text.slice(c..c + w.chars().count()), *w, "{}", enc.name());
            }
            std::fs::remove_file(&s.path).unwrap();
        }
    }

    #[test]
    fn index_continues_when_the_file_grows() {
        let t = sample().repeat(3);
        let p = file("cresce", &t.as_bytes()[..300_001]);
        let s = src(p.clone(), UTF_8, 64 << 10);
        let ix = Index::default();
        for n in [300_001, 700_000, 1_400_000, t.len()] {
            std::fs::write(&p, &t.as_bytes()[..n]).unwrap();
            ix.scan(&s, n as u64, &|| ()).unwrap();
            let mut want = 1;
            starts(&t.as_bytes()[..n], n, None, |_| {
                want += 1;
                true
            });
            assert_eq!(ix.lines(), Some(want));
        }
        std::fs::remove_file(&p).unwrap();
    }
}
