//! O texto em edição: conteúdo, seleção e desfazer.
//!
//! Cada passo de desfazer guarda uma cópia do `Rope`, que compartilha a memória
//! com a versão atual: custa alguns KB por passo, mesmo num arquivo enorme.
//! Posições são sempre índices de caractere.

use ropey::Rope;
use std::ops::Range;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

const MAX_UNDO: usize = 4000;
const GROUP_PAUSE: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub fn at(p: usize) -> Sel {
        Sel { anchor: p, head: p }
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eol {
    Crlf,
    Lf,
    Cr,
}

impl Eol {
    pub const NEW: Eol = if cfg!(windows) { Eol::Crlf } else { Eol::Lf };
    pub fn text(self) -> &'static str {
        match self {
            Eol::Crlf => "\r\n",
            Eol::Lf => "\n",
            Eol::Cr => "\r",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Eol::Crlf => "Windows (CRLF)",
            Eol::Lf => "Unix (LF)",
            Eol::Cr => "Mac antigo (CR)",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Eol::Crlf => "crlf",
            Eol::Lf => "lf",
            Eol::Cr => "cr",
        }
    }
    pub fn parse(s: &str) -> Option<Eol> {
        [Eol::Crlf, Eol::Lf, Eol::Cr].into_iter().find(|e| e.key() == s)
    }
    /// Quebra mais usada no começo do texto.
    pub fn detect(r: &Rope) -> Eol {
        let (mut crlf, mut lf, mut cr) = (0, 0, 0);
        let mut prev = ' ';
        for c in r.chars().take(200_000) {
            match (prev, c) {
                ('\r', '\n') => {
                    cr -= 1;
                    crlf += 1;
                }
                (_, '\n') => lf += 1,
                (_, '\r') => cr += 1,
                _ => {}
            }
            prev = c;
        }
        if crlf + lf + cr == 0 {
            Eol::NEW
        } else if crlf >= lf && crlf >= cr {
            Eol::Crlf
        } else if lf >= cr {
            Eol::Lf
        } else {
            Eol::Cr
        }
    }
}

/// Troca qualquer quebra de linha por `eol`.
pub fn with_eol(s: &str, eol: Eol) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                out.push_str(eol.text());
            }
            '\n' => out.push_str(eol.text()),
            c => out.push(c),
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Type,
    Erase,
    Other,
}

#[derive(Clone)]
struct State {
    text: Rope,
    sel: Sel,
    id: u64,
}

struct Group {
    kind: Kind,
    at: usize,
    when: Instant,
    /// A última tecla foi espaço: a próxima palavra começa outro passo.
    space: bool,
}

pub struct Buffer {
    text: Rope,
    pub sel: Sel,
    pub eol: Eol,
    id: u64,
    next_id: u64,
    saved: u64,
    undo: Vec<State>,
    redo: Vec<State>,
    group: Option<Group>,
}

impl Default for Buffer {
    fn default() -> Self {
        Buffer::new(Rope::new())
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Line,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    match c {
        '\n' | '\r' => Class::Line,
        c if c.is_whitespace() => Class::Space,
        c if c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36f}').contains(&c) => Class::Word,
        _ => Class::Punct,
    }
}

impl Buffer {
    pub fn new(text: Rope) -> Buffer {
        Buffer { eol: Eol::detect(&text), text, sel: Sel::default(), id: 0, next_id: 1, saved: 0, undo: vec![], redo: vec![], group: None }
    }

    pub fn text(&self) -> &Rope {
        &self.text
    }
    /// Muda a cada alteração (e volta ao desfazer).
    pub fn rev(&self) -> u64 {
        self.id
    }
    pub fn modified(&self) -> bool {
        self.id != self.saved
    }
    /// A versão `rev` está no disco.
    pub fn mark_saved(&mut self, rev: u64) {
        self.saved = rev;
        self.group = None;
    }
    pub fn mark_unsaved(&mut self) {
        self.saved = u64::MAX;
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    fn push_undo(&mut self) {
        self.undo.push(State { text: self.text.clone(), sel: self.sel, id: self.id });
        if self.undo.len() > MAX_UNDO {
            self.undo.drain(..MAX_UNDO / 10);
        }
    }

    fn touched(&mut self) {
        self.id = self.next_id;
        self.next_id += 1;
        self.redo.clear();
    }

    /// Troca `r` por `s` e deixa o cursor depois do texto novo.
    pub fn replace(&mut self, r: Range<usize>, s: &str, kind: Kind) {
        if r.is_empty() && s.is_empty() {
            return;
        }
        let n = s.chars().count();
        let space = s.chars().all(|c| c.is_whitespace()) && !s.is_empty();
        let joins = self.group.as_ref().is_some_and(|g| {
            g.kind == kind
                && g.when.elapsed() < GROUP_PAUSE
                && match kind {
                    Kind::Type => r.is_empty() && r.start == g.at && !(g.space && !space) && !s.contains(['\n', '\r']),
                    Kind::Erase => s.is_empty() && (r.end == g.at || r.start == g.at),
                    Kind::Other => false,
                }
        });
        if !joins {
            self.push_undo();
        }
        self.text.remove(r.clone());
        self.text.insert(r.start, s);
        self.sel = Sel::at(r.start + n);
        self.touched();
        self.group = (kind != Kind::Other).then(|| Group { kind, at: self.sel.head, when: Instant::now(), space });
    }

    /// Texto inteiro novo num passo só (substituir tudo, recarregar).
    pub fn replace_all(&mut self, text: Rope, sel: Sel) {
        self.push_undo();
        self.text = text;
        let max = self.text.len_chars();
        self.sel = Sel { anchor: sel.anchor.min(max), head: sel.head.min(max) };
        self.touched();
        self.group = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(State { text: std::mem::replace(&mut self.text, s.text), sel: self.sel, id: self.id });
        (self.sel, self.id, self.group) = (s.sel, s.id, None);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(State { text: std::mem::replace(&mut self.text, s.text), sel: self.sel, id: self.id });
        (self.sel, self.id, self.group) = (s.sel, s.id, None);
        true
    }

    // ------------------------------------------------------------ edição

    pub fn type_text(&mut self, s: &str) {
        let s = with_eol(s, self.eol);
        self.replace(self.sel.range(), &s, Kind::Type);
    }

    pub fn paste(&mut self, s: &str) {
        let s = with_eol(s, self.eol);
        self.replace(self.sel.range(), &s, Kind::Other);
    }

    /// Enter: repete o recuo da linha atual.
    pub fn new_line(&mut self) {
        let r = self.sel.range();
        let l = self.text.char_to_line(r.start);
        let start = self.text.line_to_char(l);
        let indent: String = self.text.slice(start..r.start).chars().take_while(|c| matches!(c, ' ' | '\t')).take(1000).collect();
        self.replace(r, &format!("{}{indent}", self.eol.text()), Kind::Other);
    }

    pub fn erase(&mut self, forward: bool, word: bool) {
        let mut r = self.sel.range();
        if r.is_empty() {
            let p = r.start;
            r = match (forward, word) {
                (true, false) => p..self.next(p),
                (true, true) => p..self.next_word(p),
                (false, false) => self.prev(p)..p,
                (false, true) => self.prev_word(p)..p,
            };
            self.replace(r, "", Kind::Erase);
        } else {
            self.replace(r, "", Kind::Other);
        }
    }

    /// Tab com várias linhas selecionadas recua; Shift+Tab tira um recuo.
    pub fn indent(&mut self, back: bool) {
        let r = self.sel.range();
        let (a, mut b) = (self.text.char_to_line(r.start), self.text.char_to_line(r.end));
        if !back && a == b {
            return self.replace(r, "\t", Kind::Type);
        }
        if b > a && self.text.line_to_char(b) == r.end {
            b -= 1;
        }
        let mut t = self.text.clone();
        let (mut sel, mut any) = (self.sel, false);
        // de baixo para cima: as posições das linhas de cima não mudam
        for l in (a..=b).rev() {
            let at = t.line_to_char(l);
            let shift = |p: &mut usize, del: usize, ins: usize| {
                if *p > at || (*p == at && ins > 0 && r.start != at) {
                    *p = (*p + ins).max(at + del) - del;
                }
            };
            if back {
                let mut n = 0;
                for c in t.line(l).chars().take(4) {
                    match c {
                        '\t' if n == 0 => {
                            n = 1;
                            break;
                        }
                        ' ' => n += 1,
                        _ => break,
                    }
                }
                if n > 0 {
                    t.remove(at..at + n);
                    shift(&mut sel.anchor, n, 0);
                    shift(&mut sel.head, n, 0);
                    any = true;
                }
            } else if self.line_end(l) > self.text.line_to_char(l) {
                t.insert(at, "\t");
                shift(&mut sel.anchor, 0, 1);
                shift(&mut sel.head, 0, 1);
                any = true;
            }
        }
        if any {
            self.replace_all(t, sel);
        }
    }

    pub fn set_eol(&mut self, eol: Eol) {
        self.eol = eol;
        let line = self.text.char_to_line(self.sel.head);
        let col = self.sel.head - self.text.line_to_char(line);
        let mut b = ropey::RopeBuilder::new();
        // por linhas: um CRLF nunca fica dividido entre dois pedaços
        for l in self.text.lines() {
            b.append(&with_eol(&String::from(l), eol));
        }
        let t = b.finish();
        if t != self.text {
            let p = t.line_to_char(line) + col;
            self.replace_all(t, Sel::at(p));
        }
    }

    pub fn selected(&self) -> String {
        self.text.slice(self.sel.range()).to_string()
    }

    // ------------------------------------------------------------ posições

    /// Fim da linha, sem a quebra.
    pub fn line_end(&self, l: usize) -> usize {
        let s = self.text.line_to_char(l);
        let t = self.text.line(l);
        let mut n = t.len_chars();
        while n > 0 && matches!(t.char(n - 1), '\n' | '\r') {
            n -= 1;
        }
        s + n
    }

    pub fn next(&self, p: usize) -> usize {
        let s: String = self.text.chars_at(p).take(32).collect();
        p + s.graphemes(true).next().map_or(0, |g| g.chars().count())
    }
    pub fn prev(&self, p: usize) -> usize {
        let s = self.text.slice(p.saturating_sub(32)..p).to_string();
        p - s.graphemes(true).next_back().map_or(0, |g| g.chars().count())
    }

    pub fn next_word(&self, p: usize) -> usize {
        let max = self.text.len_chars();
        if p >= max {
            return max;
        }
        let k = class(self.text.char(p));
        if k == Class::Line {
            return self.next(p);
        }
        let mut q = p;
        let mut it = self.text.chars_at(p).peekable();
        while k != Class::Space && it.next_if(|c| class(*c) == k).is_some() {
            q += 1;
        }
        while it.next_if(|c| class(*c) == Class::Space).is_some() {
            q += 1;
        }
        q
    }
    pub fn prev_word(&self, p: usize) -> usize {
        let mut q = p;
        while q > 0 && class(self.text.char(q - 1)) == Class::Space {
            q -= 1;
        }
        if q == 0 {
            return 0;
        }
        let k = class(self.text.char(q - 1));
        if k == Class::Line {
            return if q == p { self.prev(p) } else { q };
        }
        while q > 0 && class(self.text.char(q - 1)) == k {
            q -= 1;
        }
        q
    }
    /// Palavra (ou sequência do mesmo tipo) em volta de `p`.
    pub fn word_at(&self, p: usize) -> Range<usize> {
        let max = self.text.len_chars();
        let here = (p < max).then(|| class(self.text.char(p))).filter(|k| *k != Class::Line);
        let k = match here {
            Some(Class::Word) => Class::Word,
            _ if p > 0 && class(self.text.char(p - 1)) == Class::Word => Class::Word,
            Some(k) => k,
            None => return p..p,
        };
        let (mut a, mut b) = (p, p);
        while a > 0 && class(self.text.char(a - 1)) == k {
            a -= 1;
        }
        while b < max && class(self.text.char(b)) == k {
            b += 1;
        }
        a..b
    }

    pub fn move_to(&mut self, p: usize, extend: bool) {
        self.sel.head = p.min(self.text.len_chars());
        if !extend {
            self.sel.anchor = self.sel.head;
        }
        self.group = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> Buffer {
        Buffer::new(Rope::from_str(s))
    }

    #[test]
    fn typing_groups_by_word_and_undo_restores_saved_state() {
        let mut t = b("");
        for c in "bom dia a todos".chars() {
            t.type_text(&c.to_string());
        }
        assert!(t.modified());
        t.undo();
        assert_eq!(t.text().to_string(), "bom dia a ");
        t.undo();
        t.undo();
        assert_eq!(t.text().to_string(), "bom ");
        t.redo();
        assert_eq!(t.text().to_string(), "bom dia ");
        while t.undo() {}
        assert!(!t.modified() && t.text().len_chars() == 0);
        t.type_text("x");
        assert!(!t.can_redo());
        t.mark_saved(t.rev());
        t.type_text("y");
        assert!(t.modified());
        t.undo();
        assert!(!t.modified(), "salvar encerra o passo");
        t.undo();
        assert!(t.modified());
    }

    #[test]
    fn erase_and_move_by_grapheme() {
        // família de emojis, acento combinante e CRLF contam como um caractere
        let mut t = b("a👨‍👩‍👧e\u{301}\r\nz");
        t.move_to(1, false);
        t.erase(true, false);
        assert_eq!(t.text().to_string(), "ae\u{301}\r\nz");
        assert_eq!(t.next(1), 3);
        assert_eq!(t.next(3), 5);
        t.move_to(5, false);
        t.erase(false, false);
        assert_eq!(t.text().to_string(), "ae\u{301}z");
        t.move_to(0, false);
        t.erase(false, false);
        t.move_to(99, false);
        t.erase(true, true);
        assert_eq!(t.text().to_string(), "ae\u{301}z");
    }

    #[test]
    fn words() {
        let t = b("olá, mundo_1  novo\r\nfim");
        assert_eq!([t.next_word(0), t.next_word(3), t.next_word(5), t.next_word(18)], [3, 5, 14, 20]);
        assert_eq!([t.prev_word(23), t.prev_word(20), t.prev_word(14), t.prev_word(5), t.prev_word(3)], [20, 18, 5, 3, 0]);
        assert_eq!(t.word_at(7), 5..12);
        assert_eq!(t.word_at(12), 5..12);
        assert_eq!(t.word_at(18), 14..18);
    }

    #[test]
    fn line_breaks_follow_the_file() {
        let mut t = b("  a\r\nb");
        assert_eq!(t.eol, Eol::Crlf);
        t.move_to(3, false);
        t.new_line();
        t.paste("x\ny\rz");
        assert_eq!(t.text().to_string(), "  a\r\n  x\r\ny\r\nz\r\nb");
        t.set_eol(Eol::Lf);
        assert_eq!(t.text().to_string(), "  a\n  x\ny\nz\nb");
        assert_eq!(t.sel.head, 11);
        t.undo();
        assert_eq!(t.text().line(1).to_string(), "  x\r\n");
        assert_eq!(b("a\rb\rc\n").eol, Eol::Cr);
        assert_eq!(b("a\nb\nc\r\n").eol, Eol::Lf);
        assert_eq!(b("sem quebra").eol, Eol::NEW);
    }

    #[test]
    fn indent_block() {
        let mut t = b("a\n\nb\nc");
        t.sel = Sel { anchor: 0, head: 5 };
        t.indent(false);
        assert_eq!(t.text().to_string(), "\ta\n\n\tb\nc");
        assert_eq!(t.sel.range(), 0..7);
        t.indent(true);
        assert_eq!(t.text().to_string(), "a\n\nb\nc");
        let mut t = b("      x\n\ty");
        t.sel = Sel { anchor: 7, head: 9 };
        t.indent(true);
        assert_eq!(t.text().to_string(), "  x\ny");
        assert_eq!(t.sel, Sel { anchor: 3, head: 4 });
    }

    #[test]
    fn random_edits_undo_back_to_start() {
        let start = "linha um\r\nlinha dois\r\n\r\nação é útil\n".repeat(20);
        let mut t = b(&start);
        let mut x = 12345u64;
        let mut r = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n.max(1) as u64) as usize
        };
        for _ in 0..3000 {
            let n = t.text().len_chars() + 1;
            t.sel = Sel { anchor: r(n), head: r(n) };
            if r(3) > 0 {
                t.sel.anchor = t.sel.head;
            }
            match r(7) {
                0 => t.type_text("é"),
                1 => t.new_line(),
                2 => t.erase(r(2) == 0, r(2) == 0),
                3 => t.indent(r(2) == 0),
                4 => t.paste("um\ndois"),
                5 => {
                    t.undo();
                }
                _ => t.type_text("ab "),
            }
            assert!(t.sel.range().end <= t.text().len_chars());
        }
        while t.undo() {}
        assert_eq!(t.text().to_string(), start);
        assert!(!t.modified());
    }
}
