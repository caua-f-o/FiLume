//! Só as linhas que interessam: um segundo texto, montado em segundo plano com
//! as linhas escolhidas e o número que cada uma tem no arquivo.

use crate::big::{self, Src, Twin};
use crate::buffer::Buffer;
use crate::search::{self, Query};
use crate::view::View;
use regex::Regex;
use ropey::Rope;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

/// Limite do que é mostrado.
const MAX_BYTES: usize = 256 << 20;

#[derive(Clone)]
pub enum Source {
    Text(Rope),
    File(Src, u64),
}

/// Até onde o texto já foi visto: byte e linha.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct At {
    byte: u64,
    line: u64,
}

struct Piece {
    text: String,
    nums: Vec<u64>,
    /// Começo de cada linha no arquivo, quando ele está aberto por partes.
    offs: Vec<u64>,
    to: At,
}

pub struct Filter {
    pub q: Query,
    pub not: bool,
    pub buf: Buffer,
    pub view: View,
    pub nums: Arc<Vec<u64>>,
    pub offs: Vec<u64>,
    /// Texto (revisão) já visto por inteiro ou em andamento.
    pub rev: u64,
    /// Só linhas terminadas: o arquivo está sendo acompanhado.
    pub live: bool,
    /// Linha do arquivo a mostrar assim que o filtro chegar nela.
    pub want: Option<u64>,
    first: crate::buffer::Sel,
    picked: bool,
    /// Passou do limite.
    pub cut: bool,
    at: At,
    rx: Option<Receiver<Piece>>,
    re: Regex,
    cancel: Arc<AtomicBool>,
}

impl Drop for Filter {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Linha sem o fim dela.
fn body(l: &str) -> &str {
    l.strip_suffix("\r\n").or_else(|| l.strip_suffix(['\n', '\r'])).unwrap_or(l)
}

/// Linhas de `s`: (posição, linha com o fim).
fn lines(s: &str) -> impl Iterator<Item = (usize, &str)> {
    let b = s.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        if at >= b.len() {
            return None;
        }
        let from = at;
        while at < b.len() && b[at] != b'\n' && b[at] != b'\r' {
            at += 1;
        }
        if at < b.len() {
            at += if b[at] == b'\r' && b.get(at + 1) == Some(&b'\n') { 2 } else { 1 };
        }
        Some((from, &s[from..at]))
    })
}

struct Pick<'a> {
    re: &'a Regex,
    not: bool,
    eol: &'a str,
    /// Já há linhas antes: separa com um fim de linha.
    some: bool,
}

/// Escolhe as linhas de um bloco. `live` deixa de fora a última sem fim.
fn pick(s: &str, p: &mut Pick, from: At, live: bool, off: &mut dyn FnMut(usize) -> Option<u64>) -> Piece {
    let mut o = Piece { text: String::new(), nums: vec![], offs: vec![], to: from };
    // nenhuma ocorrência no bloco inteiro: não precisa olhar linha por linha
    let none = !p.re.is_match(s) && !p.re.is_match("");
    for (at, l) in lines(s) {
        let b = body(l);
        // sem fim, ou com um CR que ainda pode ganhar o LF
        if live && (b.len() == l.len() || l.ends_with('\r') && at + l.len() == s.len()) {
            break;
        }
        if (!none && p.re.is_match(b)) != p.not {
            if p.some {
                o.text.push_str(p.eol);
            }
            p.some = true;
            o.text.push_str(b);
            o.nums.push(o.to.line);
            o.offs.extend(off(at));
        }
        o.to.line += 1;
        o.to.byte = from.byte + (at + l.len()) as u64;
    }
    o
}

impl Filter {
    pub fn new(ctx: &egui::Context, src: Source, rev: u64, q: &Query, not: bool, live: bool, eol: &'static str) -> Result<Filter, String> {
        let re = q.compile()?;
        let mut f = Filter {
            q: q.clone(),
            not,
            buf: Buffer::default(),
            view: View::default(),
            nums: Arc::default(),
            offs: vec![],
            rev,
            live,
            want: None,
            first: Default::default(),
            picked: false,
            cut: false,
            at: At::default(),
            rx: None,
            re,
            cancel: Arc::default(),
        };
        f.buf.eol = [crate::buffer::Eol::Crlf, crate::buffer::Eol::Lf, crate::buffer::Eol::Cr].into_iter().find(|e| e.text() == eol).unwrap_or(f.buf.eol);
        if let Source::File(s, _) = &src {
            f.at.byte = s.bom;
        }
        f.run(ctx, src, eol);
        Ok(f)
    }

    fn run(&mut self, ctx: &egui::Context, src: Source, eol: &'static str) {
        let (tx, rx) = channel();
        let (re, not, live, from, some, cancel, ctx) = (self.re.clone(), self.not, self.live, self.at, !self.nums.is_empty(), self.cancel.clone(), ctx.clone());
        let work = move || {
            let mut p = Pick { re: &re, not, eol, some };
            let mut at = from;
            match src {
                Source::Text(t) => {
                    for (_, s) in search::blocks_from(&t, from.byte as usize) {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let o = pick(&s, &mut p, at, live, &mut |_| None);
                        at = o.to;
                        if tx.send(o).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
                Source::File(src, size) => {
                    let _ = big::blocks(&src, from.byte, size, &cancel, &mut |off, raw, text| {
                        let mut tw = Twin::new(&src, raw, text);
                        let mut o = pick(text, &mut p, at, live, &mut |b| {
                            tw.seek(b);
                            Some(off + tw.at.0 as u64)
                        });
                        // no arquivo, a posição anda em bytes dele
                        let seen = (o.to.byte - at.byte) as usize;
                        o.to.byte = off
                            + if seen == text.len() {
                                raw.len()
                            } else {
                                tw.seek(seen);
                                tw.at.0
                            } as u64;
                        let stop = seen < text.len();
                        at = o.to;
                        let ok = tx.send(o).is_ok();
                        ctx.request_repaint();
                        ok && !stop
                    });
                }
            }
        };
        self.rx = Some(rx);
        // texto pequeno: pronto já neste quadro
        std::thread::spawn(work);
    }

    pub fn chosen(&mut self) {
        self.picked = true;
    }
    /// A pessoa escolheu um lugar aqui.
    pub fn touched(&self) -> bool {
        self.picked || self.buf.sel != self.first
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Junta o que chegou. `true` se algo mudou.
    pub fn poll(&mut self) -> bool {
        let mut news = false;
        let stick = self.live && self.view.tail();
        while let Some(r) = self.rx.as_ref().map(|r| r.try_recv()) {
            match r {
                Ok(p) => {
                    self.at = p.to;
                    if self.cut || p.nums.is_empty() {
                        continue;
                    }
                    self.buf.append(&p.text);
                    Arc::make_mut(&mut self.nums).extend(p.nums);
                    self.offs.extend(p.offs);
                    news = true;
                    if self.buf.text().len_bytes() > MAX_BYTES {
                        self.cut = true;
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.rx = None,
            }
        }
        if let Some(n) = self.want.filter(|n| self.rx.is_none() || self.nums.last().is_some_and(|l| l >= n)) {
            self.want = None;
            if !self.touched() && !self.nums.is_empty() {
                let at = self.buf.text().line_to_char(self.near(n));
                self.buf.select(crate::buffer::Sel::at(at));
                self.first = self.buf.sel;
                self.view.reveal = true;
            }
        } else if news && stick {
            self.view.go_end();
        }
        news
    }

    /// O texto só cresceu: continua de onde parou.
    pub fn more(&mut self, ctx: &egui::Context, src: Source, rev: u64, eol: &'static str) {
        if self.rx.is_none() && self.rev != rev {
            self.rev = rev;
            if !self.cut {
                self.run(ctx, src, eol);
            }
        }
    }

    /// Linha mostrada mais próxima da linha `n` do arquivo.
    pub fn near(&self, n: u64) -> usize {
        self.nums.partition_point(|x| *x < n).min(self.nums.len().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::big::tests::{file, sample, src};

    fn wait(f: &mut Filter) {
        while f.busy() {
            f.poll();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    fn plain(t: &str, re: &Regex, not: bool) -> (String, Vec<u64>) {
        let v: Vec<(usize, &str)> = lines(t).map(|l| body(l.1)).enumerate().filter(|(_, l)| re.is_match(l) != not).collect();
        (v.iter().map(|x| x.1).collect::<Vec<_>>().join("\n"), v.iter().map(|x| x.0 as u64).collect())
    }

    #[test]
    fn memory_and_file_agree() {
        let ctx = egui::Context::default();
        let t = sample().repeat(6);
        let data: Vec<u8> = t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let s = src(file("filtro", &data), encoding_rs::UTF_16LE, 64 << 10);
        for (text, regex, not) in [("77", false, false), (r"^\d+ ação$", true, false), ("é", false, true), ("nada disso", false, false), (r"^$", true, false)] {
            let q = Query { text: text.into(), regex, ..Default::default() };
            let want = plain(&t, &q.compile().unwrap(), not);
            for source in [Source::Text(Rope::from_str(&t)), Source::File(s.clone(), data.len() as u64)] {
                let mut f = Filter::new(&ctx, source.clone(), 1, &q, not, false, "\n").unwrap();
                wait(&mut f);
                assert_eq!((&f.buf.text().to_string(), &*f.nums), (&want.0, &want.1), "{text}");
                if let Source::File(..) = source {
                    for (n, o) in f.nums.iter().zip(&f.offs).step_by(401) {
                        let (p, _) = big::load(&s, *o).unwrap();
                        let c = p.char_of(big::Pos { off: *o, col: 0 });
                        assert_eq!(body(&p.text.line(p.text.char_to_line(c)).to_string()), body(lines(&t).nth(*n as usize).unwrap().1));
                    }
                }
            }
        }
        std::fs::remove_file(&s.path).unwrap();
    }

    #[test]
    fn grows_with_the_text() {
        let ctx = egui::Context::default();
        let t = sample();
        let q = Query { text: "9".into(), ..Default::default() };
        // cortes no meio de linhas e até entre CR e LF
        let cuts: Vec<usize> = (1..=25).map(|i| (t.len() * i / 25..).find(|p| t.is_char_boundary(*p)).unwrap()).collect();
        let p = file("vivo", b"");
        let s = src(p.clone(), encoding_rs::UTF_8, 64 << 10);
        for on_disk in [false, true] {
            let make = |n: usize| {
                if on_disk {
                    std::fs::write(&p, &t[..n]).unwrap();
                    Source::File(s.clone(), n as u64)
                } else {
                    Source::Text(Rope::from_str(&t[..n]))
                }
            };
            let mut f = Filter::new(&ctx, make(cuts[0]), 0, &q, false, true, "\n").unwrap();
            wait(&mut f);
            for (i, c) in cuts.iter().enumerate().skip(1) {
                f.more(&ctx, make(*c), i as u64, "\n");
                wait(&mut f);
            }
            // o texto de teste termina em fim de linha, mas talvez num CR
            f.live = false;
            f.more(&ctx, make(t.len()), 99, "\n");
            wait(&mut f);
            let want = plain(&t, &q.compile().unwrap(), false);
            assert_eq!((f.buf.text().to_string(), &*f.nums), (want.0, &want.1));
        }
        std::fs::remove_file(&p).unwrap();
    }
}
