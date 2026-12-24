//! Localizar e substituir. Roda sobre uma cópia do texto (barata: o `Rope`
//! compartilha memória) em segundo plano. Até 32 MB o texto é examinado inteiro;
//! acima disso, em blocos que terminam em fim de linha.

use regex::{Regex, RegexBuilder};
use ropey::{Rope, RopeBuilder};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const WHOLE: usize = 32 << 20;
const BLOCK: usize = 4 << 20;
/// Buscas em textos até este tamanho são feitas na hora.
const INSTANT: usize = 1 << 20;
pub const MAX_HITS: usize = 1_000_000;

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Query {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

impl Query {
    pub fn compile(&self) -> Result<Regex, String> {
        let mut p = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        if self.word {
            p = format!(r"\b(?:{p})\b");
        }
        RegexBuilder::new(&p).case_insensitive(!self.case).multi_line(true).crlf(true).build().map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => "expressão grande demais".into(),
            _ => "expressão inválida".to_string(),
        })
    }
}

/// Pedaços do texto (posição em bytes, conteúdo), cortados em fim de linha.
fn blocks(t: &Rope) -> impl Iterator<Item = (usize, String)> + '_ {
    blocks_from(t, 0)
}

pub fn blocks_from(t: &Rope, from: usize) -> impl Iterator<Item = (usize, String)> + '_ {
    let size = if t.len_bytes() <= WHOLE { usize::MAX } else { BLOCK };
    let mut at = from;
    std::iter::from_fn(move || {
        let max = t.len_bytes();
        if at >= max {
            return None;
        }
        let end = match at.checked_add(size).filter(|e| *e < max) {
            Some(e) => {
                let l = t.byte_to_line(e);
                // linha maior que o bloco: leva a linha inteira
                let b = t.line_to_byte(l);
                if b > at { b } else { t.line_to_byte((l + 1).min(t.len_lines())) }
            }
            None => max,
        };
        let s = t.byte_slice(at..end).to_string();
        let from = at;
        at = end;
        Some((from, s))
    })
}

/// Todas as ocorrências, em bytes.
pub fn find_all(t: &Rope, re: &Regex, cancel: &AtomicBool) -> Vec<Range<usize>> {
    let mut v = Vec::new();
    for (from, s) in blocks(t) {
        for m in re.find_iter(&s) {
            if !m.is_empty() {
                v.push(from + m.start()..from + m.end());
            }
            if v.len() >= MAX_HITS || (v.len() % 1024 == 0 && cancel.load(Ordering::Relaxed)) {
                return v;
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return v;
        }
    }
    v
}

/// Texto que entra no lugar da ocorrência `hit` (bytes).
pub fn replacement(t: &Rope, re: &Regex, q: &Query, hit: &Range<usize>, with: &str) -> String {
    if !q.regex {
        return with.to_string();
    }
    // com o contexto das linhas: ^, $ e \b dependem dos vizinhos
    let a = t.line_to_byte(t.byte_to_line(hit.start));
    let b = t.line_to_byte((t.byte_to_line(hit.end) + 1).min(t.len_lines()));
    let s = t.byte_slice(a..b).to_string();
    let mut out = String::new();
    match re.captures_at(&s, hit.start - a).filter(|c| c.get(0).is_some_and(|m| m.start() + a == hit.start)) {
        Some(c) => c.expand(with, &mut out),
        None => out.push_str(with),
    }
    out
}

pub fn replace_all(t: &Rope, re: &Regex, q: &Query, with: &str) -> (Rope, usize) {
    let mut out = RopeBuilder::new();
    let mut n = 0;
    let mut buf = String::new();
    for (_, s) in blocks(t) {
        let mut last = 0;
        buf.clear();
        for c in re.captures_iter(&s) {
            let m = c.get(0).unwrap();
            if m.is_empty() {
                continue;
            }
            buf.push_str(&s[last..m.start()]);
            if q.regex { c.expand(with, &mut buf) } else { buf.push_str(with) }
            last = m.end();
            n += 1;
        }
        buf.push_str(&s[last..]);
        out.append(&buf);
    }
    (out.finish(), n)
}

/// Ocorrências mantidas em dia com o texto e a busca digitada.
#[derive(Default)]
pub struct Finder {
    pub hits: Arc<Vec<Range<usize>>>,
    pub error: Option<String>,
    pub busy: bool,
    key: Option<(u64, u64, Query)>,
    /// Tamanho do texto da última busca.
    len: usize,
    slot: Arc<Mutex<Option<(u64, Vec<Range<usize>>)>>>,
    serial: u64,
    cancel: Arc<AtomicBool>,
}

impl Finder {
    /// `grew`: desde essa revisão o texto só ganhou coisas no fim.
    pub fn update(&mut self, ctx: &egui::Context, tab: u64, rev: u64, text: &Rope, q: &Query, grew: impl Fn(u64) -> bool) {
        if let Some((n, v)) = self.slot.lock().unwrap().take() {
            if n == self.serial {
                self.hits = Arc::new(v);
                self.busy = false;
            }
        }
        let key = (tab, rev, q.clone());
        if self.key.as_ref() == Some(&key) {
            return;
        }
        if let Some((t, r, old)) = &self.key {
            if *t == tab && old == q && *r != rev && self.error.is_none() && !q.text.is_empty() && grew(*r) {
                if self.busy {
                    return; // termina a busca em andamento e então continua dela
                }
                // a última linha podia estar pela metade
                let from = text.line_to_byte(text.byte_to_line(self.len.min(text.len_bytes())));
                if let (true, Ok(re)) = (text.len_bytes() - from <= 16 * INSTANT, q.compile()) {
                    let v = Arc::make_mut(&mut self.hits);
                    v.truncate(v.partition_point(|h| h.start < from));
                    if v.len() < MAX_HITS {
                        v.extend(re.find_iter(&text.byte_slice(from..).to_string()).filter(|m| !m.is_empty()).map(|m| from + m.start()..from + m.end()));
                    }
                    self.key = Some(key);
                    self.len = text.len_bytes();
                    return;
                }
            }
        }
        self.key = Some(key);
        self.len = text.len_bytes();
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.serial += 1;
        self.error = None;
        self.busy = false;
        // posições antigas não valem para o texto novo
        self.hits = Arc::default();
        if q.text.is_empty() {
            return;
        }
        let re = match q.compile() {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        if text.len_bytes() <= INSTANT {
            self.hits = Arc::new(find_all(text, &re, &self.cancel));
            return;
        }
        self.busy = true;
        let (slot, cancel, n, text, ctx) = (self.slot.clone(), self.cancel.clone(), self.serial, text.clone(), ctx.clone());
        std::thread::spawn(move || {
            // digitando rápido, só a última busca chega a rodar
            std::thread::sleep(std::time::Duration::from_millis(80));
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let v = find_all(&text, &re, &cancel);
            if !cancel.load(Ordering::Relaxed) {
                *slot.lock().unwrap() = Some((n, v));
                ctx.request_repaint();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(t: &str, case: bool, word: bool, regex: bool) -> Query {
        Query { text: t.into(), case, word, regex }
    }
    fn count(t: &str, q: Query) -> usize {
        find_all(&Rope::from_str(t), &q.compile().unwrap(), &AtomicBool::new(false)).len()
    }

    #[test]
    fn options() {
        let t = "Ação ação AÇÃO reação a.b aXb\r\nfim\r\n";
        assert_eq!(count(t, q("ação", false, false, false)), 4);
        assert_eq!(count(t, q("ação", true, false, false)), 2);
        assert_eq!(count(t, q("ação", false, true, false)), 3);
        assert_eq!(count(t, q("a.b", false, false, false)), 1);
        assert_eq!(count(t, q("a.b", false, false, true)), 2);
        assert_eq!(count(t, q("b$", false, false, true)), 1);
        assert_eq!(count(t, q("x*", false, false, true)), 1);
        assert!(q("(", false, false, true).compile().is_err());
        assert!(q("(", false, false, false).compile().is_ok());
    }

    #[test]
    fn replace_literal_and_groups() {
        let r = Rope::from_str("um=1\r\ndois=2\r\n");
        let k = q(r"^(\w+)=(\d)$", false, false, true);
        let re = k.compile().unwrap();
        let (t, n) = replace_all(&r, &re, &k, "$2:${1}");
        assert_eq!((t.to_string().as_str(), n), ("1:um\r\n2:dois\r\n", 2));
        assert_eq!(replacement(&r, &re, &k, &(6..12), "$2-$1"), "2-dois");
        let k = q("=", false, false, false);
        assert_eq!(replace_all(&r, &k.compile().unwrap(), &k, "$1").0.to_string(), "um$11\r\ndois$12\r\n");
    }

    #[test]
    fn big_text_in_blocks_matches_whole() {
        let line = "linha com ação no meio e fim\r\n";
        let n = (WHOLE + (3 << 20)) / line.len();
        let mut s = line.repeat(n);
        // uma linha maior que o bloco
        s.push_str(&"ação ".repeat(BLOCK / 4));
        let r = Rope::from_str(&s);
        let k = q("ação", true, true, false);
        let re = k.compile().unwrap();
        let v = find_all(&r, &re, &AtomicBool::new(false));
        assert_eq!(v.len(), (n + BLOCK / 4).min(MAX_HITS));
        assert!(v.iter().step_by(9973).all(|h| r.byte_slice(h.clone()) == "ação"));
        let (t, c) = replace_all(&r, &re, &k, "x");
        assert_eq!(c, n + BLOCK / 4);
        assert_eq!(t.len_bytes(), s.len() - c * 5);
    }
}
