//! Cores e dobras de um texto em edição. O analisador trabalha numa cópia em
//! UTF-8; aqui ela é mantida igual ao `Rope` achando só o trecho que mudou, e
//! analisada sob demanda: primeiro o que está na tela, o resto aos poucos.

use crate::lang::{Class, Lang};
use filume_core::lexer::Lexer;
use ropey::Rope;
use std::time::{Duration, Instant};

/// Acima disto o texto fica sem cores.
pub const MAX: usize = 32 << 20;
/// Quanto analisar de cada vez sem atrasar o quadro.
const STEP: usize = 64 << 10;

const HEADER: i32 = 0x2000;
const WHITE: i32 = 0x1000;
const NUMBER: i32 = 0xfff;

pub struct Highlighter {
    pub lang: &'static Lang,
    lexer: Lexer,
    table: [Class; 256],
    synced: Rope,
    rev: Option<u64>,
    done: usize,
}

/// Linhas trocadas por uma edição: a partir de `at`, `old` viraram `new`.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Change {
    pub at: usize,
    pub old: usize,
    pub new: usize,
}

/// Trecho diferente entre dois textos, em bytes: início comum e fim comum.
/// Pedaços compartilhados (mesmo endereço) nem são lidos.
fn diff(a: &Rope, b: &Rope) -> Option<(usize, usize)> {
    fn same(x: &[u8], y: &[u8]) -> bool {
        x.len() == y.len() && (std::ptr::eq(x.as_ptr(), y.as_ptr()) || x == y)
    }
    let (la, lb) = (a.len_bytes(), b.len_bytes());
    let least = la.min(lb);
    let mut head = 0;
    let (mut ia, mut ib) = (a.chunks(), b.chunks());
    let (mut x, mut y): (&[u8], &[u8]) = (&[], &[]);
    while head < least {
        if x.is_empty() {
            x = ia.next().unwrap_or("").as_bytes();
        }
        if y.is_empty() {
            y = ib.next().unwrap_or("").as_bytes();
        }
        let n = x.len().min(y.len());
        if n == 0 {
            break;
        }
        if !same(&x[..n], &y[..n]) {
            head += x.iter().zip(y).take_while(|(p, q)| p == q).count();
            break;
        }
        head += n;
        (x, y) = (&x[n..], &y[n..]);
    }
    if head == la && head == lb {
        return None;
    }
    // não parar no meio de um caractere
    head = a.char_to_byte(a.byte_to_char(head)).min(b.char_to_byte(b.byte_to_char(head)));
    let mut tail = 0;
    let (mut ia, mut ib) = (a.chunks_at_byte(la).0, b.chunks_at_byte(lb).0);
    let (mut x, mut y): (&[u8], &[u8]) = (&[], &[]);
    // no fim, `prev` devolve o último pedaço já entregue
    while tail < least - head {
        if x.is_empty() {
            x = ia.prev().unwrap_or("").as_bytes();
            if tail == 0 && x.is_empty() {
                break;
            }
        }
        if y.is_empty() {
            y = ib.prev().unwrap_or("").as_bytes();
        }
        let n = x.len().min(y.len());
        if n == 0 {
            break;
        }
        let (p, q) = (&x[x.len() - n..], &y[y.len() - n..]);
        if !same(p, q) {
            tail += p.iter().rev().zip(q.iter().rev()).take_while(|(p, q)| p == q).count();
            break;
        }
        tail += n;
        (x, y) = (&x[..x.len() - n], &y[..y.len() - n]);
    }
    tail = tail.min(least - head);
    let up = |r: &Rope, p: usize| {
        let c = r.byte_to_char(p);
        if r.char_to_byte(c) == p { p } else { r.char_to_byte(c + 1) }
    };
    tail = (la - up(a, la - tail)).min(lb - up(b, lb - tail));
    Some((head, tail))
}

impl Highlighter {
    pub fn new(lang: &'static Lang) -> Option<Highlighter> {
        Some(Highlighter { lang, lexer: lang.lexer()?, table: lang.table(), synced: Rope::new(), rev: None, done: 0 })
    }

    /// Acompanha o texto. `None`: nada mudou desde a última vez.
    pub fn sync(&mut self, text: &Rope, rev: u64) -> Option<Change> {
        if self.rev == Some(rev) && self.synced.is_instance(text) {
            return None;
        }
        self.rev = Some(rev);
        let (head, tail) = diff(&self.synced, text)?;
        let (a, b) = (self.synced.len_bytes() - tail, text.len_bytes() - tail);
        let ins = text.byte_slice(head..b).to_string();
        self.lexer.edit(head, a - head, &ins);
        let at = text.byte_to_line(head);
        let c = Change { at, old: self.synced.byte_to_line(a) - at.min(self.synced.byte_to_line(a)), new: text.byte_to_line(b) - at };
        self.synced = text.clone();
        self.done = self.done.min(head);
        Some(c)
    }

    /// Deixa pronto até o byte `until`, por no máximo `limit`. `false`: ainda
    /// falta alguma coisa do texto (peça outro quadro).
    pub fn run(&mut self, until: usize, limit: Duration) -> bool {
        let t = Instant::now();
        let len = self.synced.len_bytes();
        loop {
            // depois do que está na tela, continua aos poucos
            let goal = if self.done < until { until } else { len };
            let was = self.done;
            self.done = self.lexer.run(goal, STEP);
            if self.done >= len || self.done == was && was >= goal {
                return true;
            }
            if self.done == was || t.elapsed() >= limit {
                // sem avanço: o analisador desistiu
                return self.done == was;
            }
        }
    }

    pub fn ready(&self) -> usize {
        self.done
    }
    pub fn class(&self, byte: usize) -> Class {
        self.lexer.styles().get(byte).map_or(Class::Plain, |s| self.table[*s as usize])
    }
    /// Uma classe por byte do trecho.
    pub fn classes(&self, r: std::ops::Range<usize>) -> impl Iterator<Item = Class> + '_ {
        let s = self.lexer.styles();
        s[r.start.min(s.len())..r.end.min(s.len())].iter().map(|s| self.table[*s as usize])
    }

    /// Níveis das linhas; a vazia depois da última quebra não é de ninguém.
    fn levels(&self) -> &[i32] {
        let v = self.lexer.levels();
        let last = v.len().saturating_sub(1);
        if last > 0 && self.synced.line_to_byte(last.min(self.synced.len_lines())) >= self.synced.len_bytes() { &v[..last] } else { v }
    }

    /// A linha começa um bloco que pode ser dobrado?
    pub fn header(&self, l: usize) -> bool {
        let v = self.levels();
        v.get(l).is_some_and(|x| x & HEADER != 0) && v.get(l + 1).is_some_and(|n| n & WHITE != 0 || n & NUMBER > v[l] & NUMBER)
    }
    /// Última linha do bloco que começa em `l`.
    pub fn block_end(&self, l: usize) -> usize {
        let v = self.levels();
        let base = v[l] & NUMBER;
        let mut e = l;
        for (k, n) in v.iter().enumerate().skip(l + 1) {
            if n & WHITE != 0 {
                continue;
            }
            if n & NUMBER <= base {
                break;
            }
            e = k;
        }
        e
    }
    /// Todos os blocos (linha que abre, última linha).
    pub fn blocks(&self) -> Vec<(usize, usize)> {
        let v = self.levels();
        let mut out = Vec::new();
        let mut open: Vec<(usize, i32)> = Vec::new();
        let mut ink = 0;
        for (k, n) in v.iter().enumerate() {
            if n & WHITE != 0 {
                continue;
            }
            while open.last().is_some_and(|o| n & NUMBER <= o.1) {
                let o = open.pop().unwrap();
                if ink > o.0 {
                    out.push((o.0, ink));
                }
            }
            if n & HEADER != 0 {
                open.push((k, n & NUMBER));
            }
            ink = k;
        }
        while let Some(o) = open.pop() {
            if ink > o.0 {
                out.push((o.0, ink));
            }
        }
        out.sort_unstable();
        out
    }
}

/// Blocos dobrados e as linhas que eles escondem.
#[derive(Default)]
pub struct Folds {
    /// (linha que fica à vista, última escondida).
    heads: Vec<(usize, usize)>,
    /// Trechos escondidos juntos: início, fim e quantas linhas antes deles.
    hidden: Vec<(usize, usize, usize)>,
}

impl Folds {
    pub fn is_empty(&self) -> bool {
        self.heads.is_empty()
    }
    fn rebuild(&mut self) {
        self.heads.sort_unstable();
        self.hidden.clear();
        let mut n = 0;
        for (h, e) in &self.heads {
            match self.hidden.last_mut() {
                Some(x) if h < &x.1 => {
                    if *e + 1 > x.1 {
                        n += e + 1 - x.1;
                        x.1 = e + 1;
                    }
                }
                _ => {
                    self.hidden.push((h + 1, e + 1, n));
                    n += e - h;
                }
            }
        }
    }
    pub fn set(&mut self, v: Vec<(usize, usize)>) {
        self.heads = v;
        self.heads.retain(|x| x.1 > x.0);
        self.rebuild();
    }
    pub fn folded(&self, l: usize) -> bool {
        self.heads.binary_search_by_key(&l, |x| x.0).is_ok()
    }
    pub fn add(&mut self, l: usize, end: usize) {
        if !self.folded(l) && end > l {
            self.heads.push((l, end));
            self.rebuild();
        }
    }
    pub fn remove(&mut self, l: usize) {
        self.heads.retain(|x| x.0 != l);
        self.rebuild();
    }
    /// Abre tudo o que esconde a linha.
    pub fn show(&mut self, l: usize) -> bool {
        let n = self.heads.len();
        self.heads.retain(|x| !(x.0 < l && l <= x.1));
        let any = self.heads.len() != n;
        if any {
            self.rebuild();
        }
        any
    }
    /// Acompanha uma edição; o que foi mexido por dentro abre.
    pub fn shift(&mut self, c: Change) {
        if self.heads.is_empty() {
            return;
        }
        let last = c.at + c.old;
        self.heads.retain_mut(|x| {
            if x.0 > last || x.0 == last && c.old > 0 {
                *x = (x.0 - c.old + c.new, x.1 - c.old + c.new);
                true
            } else {
                // antes da mudança, ou uma mudança só na linha que ficou à vista
                x.1 < c.at || x.0 == c.at && c.old == 0 && c.new == 0
            }
        });
        self.rebuild();
    }

    /// Terminada a análise, abre o que deixou de ser bloco e acerta o fim.
    pub fn check(&mut self, h: &Highlighter) {
        let v: Vec<_> = self.heads.iter().filter(|x| h.header(x.0)).map(|x| (x.0, h.block_end(x.0))).collect();
        if v != self.heads {
            self.set(v);
        }
    }

    fn slot(&self, l: usize) -> Option<&(usize, usize, usize)> {
        self.hidden.partition_point(|x| x.0 <= l).checked_sub(1).map(|i| &self.hidden[i])
    }
    pub fn hides(&self, l: usize) -> bool {
        self.slot(l).is_some_and(|x| l < x.1)
    }
    /// Quantas linhas à vista há antes de `l` (se `l` estiver escondida, conta
    /// a que a esconde).
    pub fn index(&self, l: usize) -> usize {
        match self.slot(l) {
            Some(x) if l < x.1 => x.0 - x.2 - 1,
            Some(x) => l - x.2 - (x.1 - x.0),
            None => l,
        }
    }
    /// Linha do arquivo na posição `i` entre as que estão à vista.
    pub fn line(&self, i: usize) -> usize {
        let k = self.hidden.partition_point(|x| x.0 - x.2 <= i);
        i + k.checked_sub(1).map_or(0, |k| self.hidden[k].2 + self.hidden[k].1 - self.hidden[k].0)
    }
    /// Linhas à vista num texto de `lines` linhas.
    pub fn visible(&self, lines: usize) -> usize {
        lines - self.hidden.last().map_or(0, |x| x.2 + x.1.min(lines) - x.0.min(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang;

    fn full(l: &'static Lang, t: &Rope) -> Highlighter {
        let mut h = Highlighter::new(l).unwrap();
        h.sync(t, 0);
        while !h.run(0, Duration::from_millis(1)) {}
        h
    }

    #[test]
    fn colors_by_language() {
        let class = |id: &str, src: &str, word: &str| {
            let h = full(lang::by_id(id).unwrap(), &Rope::from_str(src));
            h.class(src.find(word).unwrap())
        };
        use Class::*;
        for (id, src, word, want) in [
            ("rust", "// é isso\nfn main() { let x: u8 = 12; }\n", "fn", Keyword),
            ("rust", "// é isso\nfn main() { let x: u8 = 12; }\n", "u8", Type),
            ("rust", "// é isso\nfn main() { let x: u8 = 12; }\n", "12", Number),
            ("rust", "// é isso\nfn main() { let x: u8 = 12; }\n", "isso", Comment),
            ("rust", "fn f<'a>() { println!(\"oi\") }", "'a", Var),
            ("rust", "fn f<'a>() { println!(\"oi\") }", "oi", Text),
            ("rust", "fn f<'a>() { println!(\"oi\") }", "println", Func),
            ("json", "{\"chave\": \"valor\", \"n\": true}", "chave", Attr),
            ("json", "{\"chave\": \"valor\", \"n\": true}", "valor", Text),
            ("json", "{\"chave\": \"valor\", \"n\": true}", "true", Keyword),
            ("python", "@dec\ndef faz(x):\n    return 'a'  # nota\n", "faz", Func),
            ("python", "@dec\ndef faz(x):\n    return 'a'  # nota\n", "nota", Comment),
            ("html", "<p class=\"a\">oi</p><script>var x = 1;</script>", "class", Attr),
            ("html", "<p class=\"a\">oi</p><script>var x = 1;</script>", "p class", Tag),
            ("html", "<p class=\"a\">oi</p><script>var x = 1;</script>", "oi", Plain),
            ("html", "<p class=\"a\">oi</p><script>var x = 1;</script>", "var", Keyword),
            ("php", "<?php echo $nome; // x\n?>", "echo", Keyword),
            ("php", "<?php echo $nome; // x\n?>", "$nome", Var),
            ("js", "const a = `x ${b}`; /* c */", "const", Keyword),
            ("js", "const a = `x ${b}`; /* c */", "x ", Text),
            ("cpp", "#include <a>\nint main() { return 0; }", "include", Pre),
            ("cpp", "#include <a>\nint main() { return 0; }", "int", Type),
            ("sql", "SELECT nome FROM t -- fim", "SELECT", Keyword),
            ("sql", "SELECT nome FROM t -- fim", "fim", Comment),
            ("batch", "@echo off\nrem nota\n", "echo", Keyword),
            ("ini", "[geral]\nchave=1\n", "geral", Tag),
            ("ini", "[geral]\nchave=1\n", "chave", Attr),
            ("yaml", "nome: valor # nota\n", "nome", Attr),
            ("yaml", "nome: valor # nota\n", "nota", Comment),
            ("toml", "[a]\nb = \"c\"\n", "b", Attr),
            ("css", ".a { color: red; } /* n */", "color", Attr),
            ("markdown", "# Título\ntexto **forte**\n", "Título", Head),
            ("markdown", "# Título\ntexto **forte**\n", "forte", Strong),
            ("diff", "+novo\n-velho\n", "novo", Add),
            ("powershell", "function Oi { Write-Host $x }", "Write", Func),
            ("shell", "if true; then echo \"a $b\"; fi # n", "then", Keyword),
            ("vb", "Dim x As Integer ' nota", "Dim", Keyword),
            ("cs", "public class A { }", "public", Keyword),
        ] {
            assert_eq!(class(id, src, word), want, "{id}: {word}");
        }
    }

    #[test]
    fn folds_follow_blocks() {
        let blocks = |id: &str, s: &str| full(lang::by_id(id).unwrap(), &Rope::from_str(s)).blocks();
        assert_eq!(blocks("rust", "fn a() {\n    if b {\n        c\n    }\n}\nfn d() {}\n"), [(0, 4), (1, 3)]);
        assert_eq!(blocks("json", "{\n  \"a\": [\n    1\n  ]\n}\n"), [(0, 4), (1, 3)]);
        assert_eq!(blocks("xml", "<a>\n  <b>\n    x\n  </b>\n</a>\n"), [(0, 4), (1, 3)]);
        let h = full(lang::by_id("python").unwrap(), &Rope::from_str("def a():\n    x\n    y\n\ndef b():\n    z\n"));
        assert!(h.header(0) && !h.header(1));
        assert_eq!((h.block_end(0), h.block_end(4)), (2, 5));
        for (a, e) in h.blocks() {
            assert_eq!(h.block_end(a), e);
        }
    }

    #[test]
    fn hidden_lines_map_both_ways() {
        let mut f = Folds::default();
        f.set(vec![(2, 5), (3, 4), (8, 9), (12, 12)]);
        let vis: Vec<usize> = (0..15).filter(|l| !f.hides(*l)).collect();
        assert_eq!(vis, [0, 1, 2, 6, 7, 8, 10, 11, 12, 13, 14]);
        assert_eq!(f.visible(15), vis.len());
        for (i, l) in vis.iter().enumerate() {
            assert_eq!((f.line(i), f.index(*l)), (*l, i));
        }
        assert_eq!(f.index(4), 2);
        f.shift(Change { at: 0, old: 0, new: 3 });
        assert!(f.folded(5) && f.hides(8) && f.folded(11));
        f.shift(Change { at: 7, old: 0, new: 0 });
        assert!(!f.folded(5) && !f.folded(6) && f.folded(11));
        assert!(f.show(12) && f.is_empty());
        // blocos colados: a linha que fecha um abre o outro
        f.set(vec![(0, 3), (3, 5)]);
        assert_eq!(f.visible(8), 3);
        assert_eq!([0, 1, 2].map(|i| f.line(i)), [0, 6, 7]);
    }

    /// Depois de qualquer sequência de edições, cores e dobras são as mesmas
    /// de quem abre o texto pronto.
    #[test]
    fn incremental_equals_fresh() {
        let bits: [(&str, &[&str]); 9] = [
            ("rust", &["fn a() {\n", "}\n", "/* ", " */", "\"", "let x = 1;\n", "// é\n", "r#\"", "\"#", "\r\n"]),
            ("cpp", &["int a() {\n", "}\n", "/* ", " */", "\"", "R\"x(", ")x\"", "#if A\n", "#endif\n", "é\r"]),
            ("js", &["`a ${", "}`", "{\n", "}\n", "/*", "*/", "'", "/x/g", "\n", "a.b()"]),
            ("python", &["def a():\n", "    x\n", "\"\"\"", "f'{", "}'", "# é\n", "\n", "\t", "class B:\n"]),
            ("html", &["<p>", "</p>\n", "<script>\n", "</script>\n", "<!--", "-->", "\"", "var a;", "<?php ", "?>"]),
            ("json", &["{\n", "}\n", "[", "]", "\"é\"", ":", "1", ",\n", "//", "\\"]),
            ("yaml", &["a:\n", "  b: 1\n", "- x\n", "|\n", "# c\n", "\"", "  ", "\n"]),
            ("xml", &["<a>\n", "</a>\n", "<!--", "-->", "<b c=\"", "\"/>", "é", "<![CDATA[", "]]>"]),
            ("lua", &["function a()\n", "end\n", "--[[", "]]", "[==[", "]==]", "\"", "if x then\n", "é"]),
        ];
        let mut x = 0x9E3779B97F4A7C15u64;
        let mut r = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n.max(1) as u64) as usize
        };
        for (id, words) in bits {
            let l = lang::by_id(id).unwrap();
            let mut t = Rope::new();
            // um texto maior que um pedaço, para passar pelo atalho de "já estava certo"
            for _ in 0..30_000 {
                let w = words[r(words.len())];
                t.insert(t.len_chars(), if r(40) == 0 { w } else { "a b\n" });
            }
            let mut h = full(l, &t);
            for step in 1..60u64 {
                for _ in 0..=r(2) {
                    let p = r(t.len_chars() + 1);
                    if r(3) == 0 {
                        t.remove(p..(p + r(30)).min(t.len_chars()));
                    } else {
                        t.insert(p, words[r(words.len())]);
                    }
                }
                h.sync(&t, step);
                // às vezes outra edição chega antes de terminar
                if r(3) > 0 {
                    while !h.run(r(t.len_bytes()), Duration::ZERO) {}
                } else {
                    h.run(r(t.len_bytes()), Duration::ZERO);
                }
                if step % 10 != 0 {
                    continue;
                }
                while !h.run(0, Duration::ZERO) {}
                let f = full(l, &t);
                assert!(h.synced == t);
                assert_eq!(h.lexer.levels().len(), t.len_lines(), "{id}");
                let bad = h.lexer.styles().iter().zip(f.lexer.styles()).position(|(a, b)| a != b);
                assert_eq!(bad, None, "{id}, passo {step}: {:?}", bad.map(|b| t.byte_slice(t.char_to_byte(t.byte_to_char(b.saturating_sub(60)))..t.char_to_byte(t.byte_to_char(b + 20))).to_string()));
                assert_eq!(h.lexer.levels(), f.lexer.levels(), "{id}, passo {step}");
            }
        }
    }

    #[test]
    fn diff_is_minimal_and_safe() {
        for (a, b, want) in [("", "", None), ("", "é", Some((0, 0))), ("aéb", "aèb", Some((1, 1))), ("aaa", "aa", Some((2, 0))), ("abc", "xabc", Some((0, 3))), ("x", "", Some((0, 0)))] {
            assert_eq!(diff(&Rope::from_str(a), &Rope::from_str(b)), want, "{a} {b}");
        }
        let a = Rope::from_str(&"linha é\n".repeat(20_000));
        let mut b = a.clone();
        b.insert(80_000, "novo");
        let (h, t) = diff(&a, &b).unwrap();
        assert_eq!((h, h + t), (a.char_to_byte(80_000), a.len_bytes()));
    }
}
