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
    more: Vec<Sel>,
    id: u64,
}

struct Group {
    kind: Kind,
    /// Cursores deixados pela última edição.
    at: Vec<usize>,
    when: Instant,
    /// A última tecla foi espaço: a próxima palavra começa outro passo.
    space: bool,
}

/// Uma troca de texto e onde a seleção fica depois, contada do começo dela.
struct Edit {
    range: Range<usize>,
    text: String,
    sel: Sel,
}

impl Edit {
    fn new(range: Range<usize>, text: String) -> Edit {
        let n = text.chars().count();
        Edit { range, text, sel: Sel::at(n) }
    }
}

/// O que muda na edição conforme a linguagem do arquivo.
#[derive(Clone, PartialEq, Debug)]
pub struct Style {
    /// Um recuo: tabulação ou espaços.
    pub unit: String,
    /// Tab no meio da linha escreve o recuo (código) ou só `\t` (texto).
    pub code: bool,
    /// Fecha parênteses e aspas sozinho.
    pub pairs: bool,
    pub quotes: &'static str,
    /// Dois-pontos no fim da linha pede recuo.
    pub colon: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style { unit: "\t".into(), code: false, pairs: false, quotes: "", colon: false }
    }
}

pub fn closer(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}
fn opener(c: char) -> Option<char> {
    match c {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

pub struct Buffer {
    text: Rope,
    /// Seleção principal. Para mudar, `select`, `move_to` ou `set_sels`.
    pub sel: Sel,
    /// Os outros cursores: nunca se sobrepõem entre si nem com o principal.
    more: Vec<Sel>,
    pub style: Style,
    pub eol: Eol,
    id: u64,
    next_id: u64,
    saved: u64,
    undo: Vec<State>,
    redo: Vec<State>,
    group: Option<Group>,
    /// Da primeira à segunda revisão, o texto só ganhou coisas no fim.
    grew: (u64, u64),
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
        // revisões nunca se repetem, nem entre textos diferentes da mesma aba
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 32;
        Buffer { eol: Eol::detect(&text), text, sel: Sel::default(), more: vec![], style: Style::default(), id, next_id: id + 1, saved: id, undo: vec![], redo: vec![], group: None, grew: (id, id) }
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
        self.undo.push(State { text: self.text.clone(), sel: self.sel, more: self.more.clone(), id: self.id });
        if self.undo.len() > MAX_UNDO {
            self.undo.drain(..MAX_UNDO / 10);
        }
    }

    fn touched(&mut self) {
        self.id = self.next_id;
        self.next_id += 1;
        self.redo.clear();
    }

    // ------------------------------------------------------------ cursores

    pub fn select(&mut self, s: Sel) {
        let max = self.text.len_chars();
        self.sel = Sel { anchor: s.anchor.min(max), head: s.head.min(max) };
        self.more.clear();
        self.group = None;
    }
    pub fn many(&self) -> bool {
        !self.more.is_empty()
    }
    pub fn others(&self) -> &[Sel] {
        &self.more
    }
    /// Todas as seleções, na ordem do texto.
    pub fn sels(&self) -> Vec<Sel> {
        let mut v = self.more.clone();
        v.push(self.sel);
        v.sort_by_key(|s| s.range().start);
        v
    }
    /// Troca todas; `main` é a principal. As que se tocam viram uma só.
    pub fn set_sels(&mut self, v: Vec<Sel>, main: usize) {
        self.group = None;
        self.put_sels(v, main);
    }
    fn put_sels(&mut self, v: Vec<Sel>, main: usize) {
        let max = self.text.len_chars();
        let mut v: Vec<(Sel, bool)> = v.into_iter().enumerate().map(|(i, s)| (Sel { anchor: s.anchor.min(max), head: s.head.min(max) }, i == main)).collect();
        if v.is_empty() {
            return;
        }
        v.sort_by_key(|(s, _)| (s.range().start, s.range().end));
        let mut out: Vec<(Sel, bool)> = Vec::with_capacity(v.len());
        for (s, m) in v {
            if let Some((p, pm)) = out.last_mut() {
                let (a, b) = (p.range(), s.range());
                if b.start < a.end || a == b || b.start == a.end && (a.is_empty() || b.is_empty()) {
                    let r = a.start..a.end.max(b.end);
                    let back = if m || a.is_empty() { s.head < s.anchor } else { p.head < p.anchor };
                    *p = if back { Sel { anchor: r.end, head: r.start } } else { Sel { anchor: r.start, head: r.end } };
                    *pm |= m;
                    continue;
                }
            }
            out.push((s, m));
        }
        let i = out.iter().position(|x| x.1).unwrap_or(0);
        self.sel = out.remove(i).0;
        self.more = out.into_iter().map(|x| x.0).collect();
    }
    /// Move cada cursor pela função dada.
    pub fn move_each(&mut self, extend: bool, f: impl Fn(&Buffer, Sel) -> usize) {
        let mut v = vec![self.sel];
        v.extend(&self.more);
        for s in &mut v {
            s.head = f(self, *s).min(self.text.len_chars());
            if !extend {
                s.anchor = s.head;
            }
        }
        self.set_sels(v, 0);
    }
    /// Alt+clique: põe um cursor em `p`, ou tira o que já estava lá.
    pub fn toggle_caret(&mut self, p: usize) {
        let mut v = self.sels();
        if let Some(i) = v.iter().position(|s| s.is_empty() && s.head == p || !s.is_empty() && s.range().contains(&p)) {
            if v.len() > 1 {
                v.remove(i);
                let n = v.len() - 1;
                self.set_sels(v, n);
            }
            return;
        }
        v.push(Sel::at(p));
        let n = v.len() - 1;
        self.set_sels(v, n);
    }
    /// Ctrl+D: seleciona a palavra ou acrescenta a próxima igual. `false`: não há.
    pub fn add_next(&mut self) -> bool {
        if self.sel.is_empty() {
            let r = self.word_at(self.sel.head);
            if r.is_empty() {
                return false;
            }
            let mut v = vec![Sel { anchor: r.start, head: r.end }];
            v.extend(&self.more);
            self.set_sels(v, 0);
            return true;
        }
        let what = self.selected_main();
        let all = self.sels();
        let from = self.sel.range().end;
        let hit = self.find_from(&what, from, self.text.len_chars(), &all).or_else(|| self.find_from(&what, 0, from, &all));
        let Some(p) = hit else { return false };
        let mut v = all;
        v.push(Sel { anchor: p, head: p + what.chars().count() });
        let n = v.len() - 1;
        self.set_sels(v, n);
        true
    }
    fn find_from(&self, what: &str, a: usize, b: usize, skip: &[Sel]) -> Option<usize> {
        let re = regex::Regex::new(&regex::escape(what)).ok()?;
        let base = self.text.char_to_byte(a);
        let hay = self.text.slice(a..b).to_string();
        let n = what.chars().count();
        let hit = re.find_iter(&hay).map(|m| self.text.byte_to_char(base + m.start())).find(|p| !skip.iter().any(|s| s.range().start < p + n && s.range().end > *p));
        hit
    }
    /// Ctrl+Shift+L: todas as iguais à seleção (ou à palavra). Até 10 mil.
    pub fn add_all(&mut self) -> usize {
        if self.sel.is_empty() && !self.add_next() {
            return 0;
        }
        let what = self.selected_main();
        let Ok(re) = regex::Regex::new(&regex::escape(&what)) else { return 0 };
        let n = what.chars().count();
        let hay = self.text.to_string();
        let v: Vec<Sel> = re.find_iter(&hay).take(10_000).map(|m| self.text.byte_to_char(m.start())).map(|p| Sel { anchor: p, head: p + n }).collect();
        let main = v.iter().position(|s| s.range() == self.sel.range()).unwrap_or(0);
        self.set_sels(v, main);
        self.more.len() + 1
    }

    // ------------------------------------------------------------ trocas

    /// Troca `r` por `s` e deixa só um cursor, depois do texto novo.
    pub fn replace(&mut self, r: Range<usize>, s: &str, kind: Kind) {
        self.more.clear();
        self.sel = Sel { anchor: r.start, head: r.end };
        self.apply(vec![Edit::new(r, s.into())], kind);
    }

    /// Uma troca por seleção, na ordem do texto, num passo só de desfazer.
    fn each(&mut self, kind: Kind, f: impl Fn(&Buffer, usize, Sel) -> Edit) {
        let v: Vec<Edit> = self.sels().into_iter().enumerate().map(|(i, s)| f(self, i, s)).collect();
        self.apply(v, kind);
    }

    /// `edits` na ordem do texto, uma por seleção.
    fn apply(&mut self, mut edits: Vec<Edit>, kind: Kind) {
        // apagar a partir de cursores vizinhos pode pedir o mesmo trecho duas vezes
        let mut end = 0;
        for e in &mut edits {
            e.range.start = e.range.start.max(end);
            e.range.end = e.range.end.max(e.range.start);
            end = e.range.end;
        }
        let main = self.sels().iter().position(|s| *s == self.sel).unwrap_or(0);
        if edits.iter().all(|e| e.range.is_empty() && e.text.is_empty()) {
            // nada a trocar: só a posição pode mudar (passar por cima do que fecha)
            let v = edits.iter().map(|e| Sel { anchor: e.range.start + e.sel.anchor, head: e.range.start + e.sel.head }).collect();
            return self.put_sels(v, main);
        }
        let first = &edits[0].text;
        let space = !first.is_empty() && first.chars().all(|c| c.is_whitespace());
        let joins = self.group.as_ref().is_some_and(|g| {
            g.kind == kind
                && g.when.elapsed() < GROUP_PAUSE
                && g.at.len() == edits.len()
                && !(kind == Kind::Type && g.space && !space)
                && edits.iter().zip(&g.at).all(|(e, at)| match kind {
                    Kind::Type => e.range.is_empty() && e.range.start == *at && !e.text.contains(['\n', '\r']),
                    Kind::Erase => e.text.is_empty() && (e.range.end == *at || e.range.start == *at),
                    Kind::Other => false,
                })
        });
        if !joins {
            self.push_undo();
        }
        let mut v = Vec::with_capacity(edits.len());
        let mut d = 0isize;
        for e in &edits {
            let at = (e.range.start as isize + d) as usize;
            self.text.remove(at..at + e.range.len());
            self.text.insert(at, &e.text);
            v.push(Sel { anchor: at + e.sel.anchor, head: at + e.sel.head });
            d += e.text.chars().count() as isize - e.range.len() as isize;
        }
        self.put_sels(v, main);
        self.touched();
        let at = self.sels().iter().map(|s| s.head).collect();
        self.group = (kind != Kind::Other).then(|| Group { kind, at, when: Instant::now(), space });
    }

    /// Texto que chegou de fora (arquivo acompanhado): não entra no desfazer
    /// nem conta como alteração.
    pub fn append(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let (old, empty, clean) = (self.id, self.text.len_bytes() == 0, !self.modified());
        self.text.insert(self.text.len_chars(), s);
        self.touched();
        self.group = None;
        if clean {
            self.saved = self.id;
        }
        self.grew = (if self.grew.1 == old { self.grew.0 } else { old }, self.id);
        if empty && s.contains(['\n', '\r']) {
            self.eol = Eol::detect(&self.text);
        }
    }
    /// Desde `rev` o texto só cresceu.
    pub fn grew_since(&self, rev: u64) -> bool {
        self.grew.1 == self.id && (self.grew.0..=self.id).contains(&rev)
    }

    /// Texto inteiro novo num passo só (substituir tudo, recarregar).
    pub fn replace_all(&mut self, text: Rope, sel: Sel) {
        self.push_undo();
        self.text = text;
        self.select(sel);
        self.touched();
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(State { text: std::mem::replace(&mut self.text, s.text), sel: self.sel, more: std::mem::replace(&mut self.more, s.more), id: self.id });
        (self.sel, self.id, self.group) = (s.sel, s.id, None);
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(State { text: std::mem::replace(&mut self.text, s.text), sel: self.sel, more: std::mem::replace(&mut self.more, s.more), id: self.id });
        (self.sel, self.id, self.group) = (s.sel, s.id, None);
        true
    }

    // ------------------------------------------------------------ edição

    pub fn type_text(&mut self, s: &str) {
        let s = with_eol(s, self.eol);
        let mut it = s.chars();
        if let (Some(c), None) = (it.next(), it.next()) {
            if self.type_pair(c) || self.type_closer(c) {
                return;
            }
        }
        self.each(Kind::Type, |_, _, x| Edit::new(x.range(), s.clone()));
    }

    /// Aspas e parênteses: envolve a seleção, fecha sozinho ou passa por cima.
    fn type_pair(&mut self, c: char) -> bool {
        if !self.style.pairs {
            return false;
        }
        let quote = self.style.quotes.contains(c);
        let Some(close) = closer(c).or(quote.then_some(c)).or(opener(c).map(|_| c)) else { return false };
        let sels = self.sels();
        if sels.iter().any(|s| !s.is_empty()) {
            // só envolve se houver o que envolver em todas
            if opener(c).is_some() || sels.iter().any(|s| s.is_empty()) {
                return false;
            }
            self.each(Kind::Other, |b, _, x| {
                let t = b.text.slice(x.range()).to_string();
                let n = x.range().len();
                Edit { range: x.range(), text: format!("{c}{t}{close}"), sel: if x.head < x.anchor { Sel { anchor: n + 1, head: 1 } } else { Sel { anchor: 1, head: n + 1 } } }
            });
            return true;
        }
        let at = |p: usize| (p < self.text.len_chars()).then(|| self.text.char(p));
        // quantas vezes `x` aparece na linha até o cursor e depois dele
        let count = |p: usize, x: char| {
            let l = self.text.char_to_line(p);
            let a = self.text.line_to_char(l);
            let b = self.line_end(l).max(p);
            if b - a > 5000 {
                return (0, 0);
            }
            (self.text.slice(a..p).chars().filter(|k| *k == x).count(), self.text.slice(p..b).chars().filter(|k| *k == x).count())
        };
        let over = |p: usize| {
            at(p) == Some(c)
                && match opener(c) {
                    Some(o) => {
                        let ((a, b), (x, y)) = (count(p, o), count(p, c));
                        x + y >= a + b
                    }
                    None => quote && count(p, c).0 % 2 == 1,
                }
        };
        if opener(c).is_some() || quote {
            if sels.iter().all(|s| over(s.head)) {
                self.each(Kind::Type, |_, _, x| Edit { range: x.range(), text: String::new(), sel: Sel::at(1) });
                return true;
            }
            if !quote {
                return false;
            }
        }
        let room = |p: usize| at(p).is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | ',' | ';' | ':' | '>'));
        let fits = |p: usize| {
            let prev = p.checked_sub(1).and_then(at);
            room(p) && !(quote && (prev.is_some_and(|k| class(k) == Class::Word || k == c || k == '\\') || count(p, c).0 % 2 == 1))
        };
        if !sels.iter().all(|s| fits(s.head)) {
            return false;
        }
        self.each(Kind::Type, |_, _, x| Edit { range: x.range(), text: format!("{c}{close}"), sel: Sel::at(1) });
        true
    }

    /// Fecha-chave no começo da linha volta para o recuo de quem abriu.
    fn type_closer(&mut self, c: char) -> bool {
        let Some(open) = opener(c).filter(|_| self.style.code) else { return false };
        let place = |b: &Buffer, x: Sel| -> Option<(usize, String)> {
            let l = b.text.char_to_line(x.head);
            let a = b.text.line_to_char(l);
            if !x.is_empty() || x.head - a > 1000 || b.text.slice(a..x.head).chars().any(|k| !matches!(k, ' ' | '\t')) {
                return None;
            }
            let mut depth = 0;
            let mut it = b.text.chars_at(x.head);
            let mut p = x.head;
            for _ in 0..200_000 {
                let k = it.prev()?;
                p -= 1;
                if k == c {
                    depth += 1;
                } else if k == open {
                    if depth == 0 {
                        return Some((a, b.lead(b.text.char_to_line(p))));
                    }
                    depth -= 1;
                }
            }
            None
        };
        if self.sels().iter().any(|x| place(self, *x).is_none()) {
            return false;
        }
        self.each(Kind::Other, |b, _, x| match place(b, x) {
            Some((a, lead)) => Edit::new(a..x.head, format!("{lead}{c}")),
            None => Edit::new(x.range(), c.to_string()),
        });
        true
    }

    /// Com vários cursores e o mesmo número de linhas copiadas, uma para cada.
    pub fn paste(&mut self, s: &str) {
        let s = with_eol(s, self.eol);
        let n = self.more.len() + 1;
        let lines: Vec<&str> = s.strip_suffix(self.eol.text()).unwrap_or(&s).split(self.eol.text()).collect();
        let split = n > 1 && lines.len() == n;
        self.each(Kind::Other, |_, i, x| Edit::new(x.range(), if split { lines[i].into() } else { s.clone() }));
    }

    /// Recuo da linha.
    fn lead(&self, l: usize) -> String {
        self.text.line(l).chars().take_while(|c| matches!(c, ' ' | '\t')).take(1000).collect()
    }

    /// Enter: repete o recuo da linha atual; em código, entra ou sai de um bloco.
    pub fn new_line(&mut self) {
        let (eol, st) = (self.eol.text(), self.style.clone());
        self.each(Kind::Other, |b, _, x| {
            let r = x.range();
            let l = b.text.char_to_line(r.start);
            let start = b.text.line_to_char(l);
            let mut lead: String = b.lead(l).chars().take(r.start - start).collect();
            if !st.code {
                return Edit::new(r, format!("{eol}{lead}"));
            }
            let before = b.text.slice(start.max(r.start.saturating_sub(2000))..r.start).chars().collect::<Vec<_>>();
            let last = before.iter().rev().find(|c| !c.is_whitespace()).copied();
            let next = (r.end < b.text.len_chars()).then(|| b.text.char(r.end));
            let opens = last.and_then(closer);
            let base = lead.clone();
            if opens.is_some() || st.colon && last == Some(':') {
                lead += &st.unit;
            }
            if opens.is_some() && next == opens {
                // entre { e }: a que fecha desce para a própria linha
                let head = format!("{eol}{lead}");
                let n = head.chars().count();
                return Edit { range: r, text: format!("{head}{eol}{base}"), sel: Sel::at(n) };
            }
            Edit::new(r, format!("{eol}{lead}"))
        });
    }

    pub fn erase(&mut self, forward: bool, word: bool) {
        let empty = self.sels().iter().all(|s| s.is_empty());
        let st = self.style.clone();
        self.each(if empty { Kind::Erase } else { Kind::Other }, |b, _, x| {
            let mut r = x.range();
            if r.is_empty() {
                let p = r.start;
                r = match (forward, word) {
                    (true, false) => p..b.next(p),
                    (true, true) => p..b.next_word(p),
                    (false, true) => b.prev_word(p)..p,
                    (false, false) => {
                        let q = b.prev(p);
                        let (c, next) = ((q < p).then(|| b.text.char(q)), (p < b.text.len_chars()).then(|| b.text.char(p)));
                        let pair = c.is_some_and(|c| next.is_some() && (closer(c) == next || st.quotes.contains(c) && next == Some(c)));
                        if st.pairs && pair {
                            q..p + 1
                        } else if st.code && st.unit != "\t" && c == Some(' ') {
                            // volta um recuo inteiro no começo da linha
                            let a = b.text.line_to_char(b.text.char_to_line(p));
                            let k = p - a;
                            let n = st.unit.len();
                            if k <= 1000 && b.text.slice(a..p).chars().all(|c| c == ' ') { p - ((k - 1) % n + 1)..p } else { q..p }
                        } else {
                            q..p
                        }
                    }
                };
            }
            Edit::new(r, String::new())
        });
    }

    /// Linhas tocadas pelas seleções, sem repetir. O fim de uma seleção no
    /// começo de uma linha não conta essa linha.
    fn lines(&self) -> Vec<usize> {
        let mut v = Vec::new();
        for s in self.sels() {
            let r = s.range();
            let (a, mut b) = (self.text.char_to_line(r.start), self.text.char_to_line(r.end));
            if b > a && self.text.line_to_char(b) == r.end {
                b -= 1;
            }
            for l in a..=b {
                if v.last().is_none_or(|x| *x < l) {
                    v.push(l);
                }
            }
        }
        v
    }

    /// Troca pedaços do texto sem ligação com as seleções, que acompanham o
    /// texto. `edits`: (posição, quantos tirar, o que pôr), em ordem.
    fn patch(&mut self, edits: Vec<(usize, usize, String)>) {
        if edits.iter().all(|e| e.1 == 0 && e.2.is_empty()) {
            return;
        }
        let mut b = Vec::with_capacity(edits.len());
        let mut d = 0isize;
        for (at, del, ins) in &edits {
            b.push((*at, *del, ins.chars().count(), d));
            d += b.last().unwrap().2 as isize - *del as isize;
        }
        // `stay`: numa inserção exatamente ali, fica antes dela
        let map = |p: usize, stay: bool| {
            let i = b.partition_point(|e| e.0 < p || e.0 == p && !stay);
            let Some(e) = i.checked_sub(1).map(|i| b[i]) else { return p };
            let at = (e.0 as isize + e.3) as usize;
            at + e.2 + (p - e.0).saturating_sub(e.1)
        };
        let mut v = vec![self.sel];
        v.extend(&self.more);
        for s in &mut v {
            let r = s.range();
            let (a, z) = if r.is_empty() { (map(r.start, false), map(r.start, false)) } else { (map(r.start, true), map(r.end, false)) };
            *s = if s.head < s.anchor { Sel { anchor: z, head: a } } else { Sel { anchor: a, head: z } };
        }
        self.push_undo();
        for (at, del, ins) in edits.iter().rev() {
            self.text.remove(*at..at + del);
            self.text.insert(*at, ins);
        }
        self.touched();
        self.set_sels(v, 0);
    }

    /// Tab com várias linhas selecionadas recua; Shift+Tab tira um recuo.
    pub fn indent(&mut self, back: bool) {
        let one_line = self.sels().iter().all(|s| self.text.char_to_line(s.anchor) == self.text.char_to_line(s.head));
        let unit = self.style.unit.clone();
        if !back && one_line {
            return self.each(Kind::Type, |b, _, x| {
                if unit == "\t" {
                    return Edit::new(x.range(), "\t".into());
                }
                // até a próxima parada
                let r = x.range();
                let col = r.start - b.text.line_to_char(b.text.char_to_line(r.start));
                Edit::new(r, " ".repeat(unit.len() - col % unit.len()))
            });
        }
        let width = if unit == "\t" { 4 } else { unit.len() };
        let mut v = Vec::new();
        for l in self.lines() {
            let at = self.text.line_to_char(l);
            if back {
                let mut n = 0;
                for c in self.text.line(l).chars().take(width) {
                    match c {
                        '\t' if n == 0 => {
                            n = 1;
                            break;
                        }
                        ' ' => n += 1,
                        _ => break,
                    }
                }
                v.push((at, n, String::new()));
            } else if self.line_end(l) > at {
                v.push((at, 0, unit.clone()));
            }
        }
        v.retain(|e| e.1 > 0 || !e.2.is_empty());
        self.patch(v);
    }

    /// Comenta as linhas das seleções ou tira o comentário. `false`: a
    /// linguagem não tem comentário.
    pub fn comment(&mut self, line: &str, block: Option<(&str, &str)>) -> bool {
        if line.is_empty() {
            let Some((a, z)) = block else { return false };
            return self.comment_block(a, z);
        }
        let n = line.chars().count();
        let ink = |b: &Buffer, l: usize| {
            let at = b.text.line_to_char(l);
            let p = at + b.text.line(l).chars().take_while(|c| matches!(c, ' ' | '\t')).count();
            (p < b.line_end(l)).then_some((p, p - at))
        };
        let mut lines = self.lines();
        if lines.len() > 1 {
            lines.retain(|l| ink(self, *l).is_some());
        }
        let has = |b: &Buffer, p: usize| {
            let s: String = b.text.chars_at(p).take(n).collect();
            let word = line.chars().all(char::is_alphabetic);
            s.eq_ignore_ascii_case(line) && !(word && b.text.chars_at(p + n).next().is_some_and(|c| c.is_alphanumeric()))
        };
        let on = !lines.is_empty() && lines.iter().all(|l| ink(self, *l).is_some_and(|(p, _)| has(self, p)));
        let v = if on {
            lines
                .iter()
                .map(|l| {
                    let p = ink(self, *l).unwrap().0;
                    let space = self.text.chars_at(p + n).next() == Some(' ');
                    (p, n + space as usize, String::new())
                })
                .collect()
        } else {
            let col = lines.iter().filter_map(|l| ink(self, *l)).map(|x| x.1).min();
            lines.iter().map(|l| (self.text.line_to_char(*l) + col.unwrap_or(self.line_end(*l) - self.text.line_to_char(*l)), 0, format!("{line} "))).collect()
        };
        self.patch(v);
        true
    }

    fn comment_block(&mut self, a: &str, z: &str) -> bool {
        let (na, nz) = (a.chars().count(), z.chars().count());
        let mut v = Vec::new();
        let mut done = 0;
        for s in self.sels() {
            // sem seleção, a linha inteira; o recuo e a quebra ficam de fora
            let mut r = s.range();
            if r.is_empty() {
                let l = self.text.char_to_line(r.start);
                r = self.text.line_to_char(l)..self.line_end(l);
            }
            while r.start < r.end && self.text.char(r.start).is_whitespace() {
                r.start += 1;
            }
            while r.start < r.end && self.text.char(r.end - 1).is_whitespace() {
                r.end -= 1;
            }
            if r.start < done || r.is_empty() {
                continue;
            }
            done = r.end;
            let t = self.text.slice(r.clone()).to_string();
            if t.len() >= a.len() + z.len() && t.starts_with(a) && t.ends_with(z) {
                let inner = &t[a.len()..t.len() - z.len()];
                let (x, y) = (inner.starts_with(' ') as usize, (inner.len() > 1 && inner.ends_with(' ')) as usize);
                v.push((r.start, na + x, String::new()));
                v.push((r.end - nz - y, nz + y, String::new()));
            } else {
                v.push((r.start, 0, format!("{a} ")));
                v.push((r.end, 0, format!(" {z}")));
            }
        }
        self.patch(v);
        true
    }

    /// Par do parêntese, colchete ou chave encostado em `p`. `same` diz se uma
    /// posição está no mesmo tipo de texto (ignora os de dentro de aspas).
    pub fn pair_at(&self, p: usize, same: &dyn Fn(usize, usize) -> bool) -> Option<(usize, usize)> {
        let max = self.text.len_chars();
        let here = [p.checked_sub(1), Some(p)].into_iter().flatten().filter(|q| *q < max).find(|q| {
            let c = self.text.char(*q);
            closer(c).or(opener(c)).is_some()
        })?;
        let c = self.text.char(here);
        let (other, forward) = closer(c).map(|o| (o, true)).or(opener(c).map(|o| (o, false)))?;
        let mut depth = 0;
        let mut it = self.text.chars_at(if forward { here + 1 } else { here });
        let mut q = here;
        for _ in 0..100_000 {
            let k = if forward { it.next()? } else { it.prev()? };
            if forward { q += 1 } else { q -= 1 }
            if (k == c || k == other) && same(here, q) {
                if k == c {
                    depth += 1;
                } else if depth == 0 {
                    return Some((here, q));
                } else {
                    depth -= 1;
                }
            }
        }
        None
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

    fn selected_main(&self) -> String {
        self.text.slice(self.sel.range()).to_string()
    }
    /// O que está selecionado; com vários cursores, um por linha.
    pub fn selected(&self) -> String {
        let v: Vec<String> = self.sels().iter().filter(|s| !s.is_empty()).map(|s| self.text.slice(s.range()).to_string()).collect();
        v.join(self.eol.text())
    }
    pub fn any_selected(&self) -> bool {
        !self.sel.is_empty() || self.more.iter().any(|s| !s.is_empty())
    }
    /// Apaga o que está selecionado (recortar).
    pub fn cut(&mut self) {
        self.each(Kind::Other, |_, _, x| Edit::new(x.range(), String::new()));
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
        self.more.clear();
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
        t.select(Sel { anchor: 0, head: 5 });
        t.indent(false);
        assert_eq!(t.text().to_string(), "\ta\n\n\tb\nc");
        assert_eq!(t.sel.range(), 0..7);
        t.indent(true);
        assert_eq!(t.text().to_string(), "a\n\nb\nc");
        let mut t = b("      x\n\ty");
        t.select(Sel { anchor: 7, head: 9 });
        t.indent(true);
        assert_eq!(t.text().to_string(), "  x\ny");
        assert_eq!(t.sel, Sel { anchor: 3, head: 4 });
    }

    fn code(s: &str) -> Buffer {
        let mut t = b(s);
        t.style = Style { unit: "    ".into(), code: true, pairs: true, quotes: "\"'", colon: true };
        t
    }
    fn typed(t: &mut Buffer, s: &str) {
        for c in s.chars() {
            if c == '\n' { t.new_line() } else { t.type_text(&c.to_string()) }
        }
    }

    #[test]
    fn pairs_close_and_are_typed_over() {
        let mut t = code("");
        typed(&mut t, "f(\"a\", [1])");
        assert_eq!(t.text().to_string(), "f(\"a\", [1])");
        assert_eq!(t.sel.head, 11);
        let mut t = code("");
        t.type_text("(");
        assert_eq!((t.text().to_string().as_str(), t.sel.head), ("()", 1));
        t.erase(false, false);
        assert_eq!(t.text().to_string(), "");
        // apóstrofo dentro de palavra e antes de texto não fecha
        let mut t = code("");
        typed(&mut t, "copo d'água");
        assert_eq!(t.text().to_string(), "copo d'água");
        let mut t = code("abc");
        t.type_text("(");
        assert_eq!(t.text().to_string(), "(abc");
        // o que fecha a mais entra de verdade
        let mut t = code("((a)");
        t.move_to(3, false);
        t.type_text(")");
        assert_eq!(t.text().to_string(), "((a))");
        // envolve a seleção e a mantém
        let mut t = code("um dois");
        t.select(Sel { anchor: 3, head: 7 });
        t.type_text("\"");
        assert_eq!((t.text().to_string().as_str(), t.sel.range()), ("um \"dois\"", 4..8));
        t.undo();
        assert_eq!(t.text().to_string(), "um dois");
        // texto comum: nada disso
        let mut t = b("");
        typed(&mut t, "(\"a");
        assert_eq!(t.text().to_string(), "(\"a");
    }

    #[test]
    fn code_indents_by_block() {
        let mut t = code("");
        t.eol = Eol::Lf;
        typed(&mut t, "fn a() {\nx;\nif b {\ny");
        assert_eq!(t.text().to_string(), "fn a() {\n    x;\n    if b {\n        y\n    }\n}");
        let mut t = code("");
        t.eol = Eol::Lf;
        typed(&mut t, "def f():\npass\n");
        assert_eq!(t.text().to_string(), "def f():\n    pass\n    ");
        t.erase(false, false);
        assert_eq!(t.text().to_string(), "def f():\n    pass\n");
        // chave que fecha digitada à mão volta para o recuo de quem abriu
        let mut t = code("  a {\n    b\n    ");
        t.move_to(99, false);
        t.type_text("}");
        assert_eq!(t.text().to_string(), "  a {\n    b\n  }");
        t.move_to(0, false);
        t.indent(false);
        assert_eq!(t.text().line(0).to_string(), "      a {\n");
        t.indent(true);
        assert_eq!(t.text().line(0).to_string(), "  a {\n");
    }

    #[test]
    fn comments_toggle() {
        let src = "a\n    b\n\n  c\n";
        let mut t = code(src);
        t.select(Sel { anchor: 0, head: src.len() });
        assert!(t.comment("//", None));
        assert_eq!(t.text().to_string(), "// a\n//     b\n\n//   c\n");
        t.comment("//", None);
        assert_eq!(t.text().to_string(), src);
        t.select(Sel::at(4));
        t.comment("#", None);
        assert_eq!((t.text().line(1).to_string().as_str(), t.sel.head), ("    # b\n", 4));
        t.undo();
        t.select(Sel::at(6));
        t.comment("", Some(("<!--", "-->")));
        assert_eq!(t.text().line(1).to_string(), "    <!-- b -->\n");
        t.comment("", Some(("<!--", "-->")));
        assert_eq!(t.text().to_string(), src);
        assert!(!t.comment("", None));
        let mut t = code("remover\nREM x\n");
        t.comment("REM", None);
        assert_eq!(t.text().line(0).to_string(), "REM remover\n");
        t.select(Sel::at(13));
        t.comment("REM", None);
        assert_eq!(t.text().line(1).to_string(), "x\n");
    }

    #[test]
    fn many_cursors() {
        let mut t = b("casa um\ncasa dois\nCasa casa\n");
        t.select(Sel::at(1));
        assert!(t.add_next() && t.add_next() && t.add_next());
        assert_eq!(t.sels().len(), 3);
        assert!(!t.add_next(), "não há outra igual");
        t.type_text("l");
        t.type_text("ar");
        assert_eq!(t.text().to_string(), "lar um\nlar dois\nCasa lar\n");
        assert_eq!(t.sels().iter().map(|s| s.head).collect::<Vec<_>>(), [3, 10, 24]);
        t.erase(false, false);
        t.undo();
        t.undo();
        assert_eq!(t.text().to_string(), "casa um\ncasa dois\nCasa casa\n");
        assert_eq!(t.sels().len(), 3, "desfazer devolve os cursores");
        assert_eq!(t.selected(), "casa\ncasa\ncasa");
        t.paste("1\n2\n3\n");
        assert_eq!(t.text().to_string(), "1 um\n2 dois\nCasa 3\n");
        t.move_each(false, |_, _| 0);
        assert!(!t.many(), "cursores no mesmo lugar viram um");
        t.toggle_caret(5);
        t.toggle_caret(5);
        assert_eq!(t.sels(), [Sel::at(0)]);
        let mut t = b("ab");
        t.toggle_caret(1);
        t.toggle_caret(2);
        t.erase(false, false);
        assert_eq!((t.text().to_string().as_str(), t.sels().len()), ("", 1));
    }

    #[test]
    fn matching_pair() {
        let t = b("a(b[c]d)e(");
        let any = |_: usize, _: usize| true;
        assert_eq!(t.pair_at(1, &any), Some((1, 7)));
        assert_eq!(t.pair_at(8, &any), Some((7, 1)));
        assert_eq!(t.pair_at(4, &any), Some((3, 5)));
        assert_eq!(t.pair_at(10, &any), None);
        assert_eq!(t.pair_at(0, &any), None);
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
            t.select(Sel { anchor: r(n), head: r(n) });
            if r(3) > 0 {
                t.select(Sel::at(t.sel.head));
            }
            if r(4) == 0 {
                for _ in 0..r(4) {
                    let p = r(n);
                    t.toggle_caret(p);
                }
            }
            t.style = if r(2) == 0 { Style::default() } else { Style { unit: "  ".into(), code: true, pairs: true, quotes: "\"", colon: false } };
            match r(11) {
                7 => t.type_text(["(", ")", "\"", "}", "{"][r(5)]),
                8 => {
                    t.comment("//", None);
                }
                9 => {
                    t.comment("", Some(("/*", "*/")));
                }
                10 => {
                    t.add_next();
                }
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
            let v = t.sels();
            assert!(v.last().unwrap().range().end <= t.text().len_chars());
            assert!(v.windows(2).all(|w| w[0].range().end <= w[1].range().start && w[0] != w[1]));
        }
        while t.undo() {}
        assert_eq!(t.text().to_string(), start);
        assert!(!t.modified());
    }
}
