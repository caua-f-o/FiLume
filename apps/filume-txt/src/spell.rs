//! Corretor ortográfico: dicionários do Hunspell (módulo opcional
//! `engine-spell`) lidos pelo spellbook, em segundo plano e só quando a pessoa
//! liga. O editor confere apenas as linhas que estão na tela.

use filume_core as core;
use ropey::Rope;
use spellbook::Dictionary;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MODULE: &str = "engine-spell";
/// Valor da opção, nome e arquivos.
pub const LANGS: [(&str, &str, &[&str]); 3] = [("pt", "Português (Brasil)", &["pt_BR"]), ("en", "Inglês", &["en_US"]), ("pt+en", "Português e inglês", &["pt_BR", "en_US"])];

/// Pasta dos dicionários (FILUME_SPELL, ou engines/spell ao lado do app).
fn dir() -> Option<PathBuf> {
    match std::env::var_os("FILUME_SPELL") {
        Some(p) => Some(p.into()),
        None => Some(std::env::current_exe().ok()?.parent()?.join("engines").join("spell")),
    }
}

fn files(lang: &str) -> &'static [&'static str] {
    LANGS.iter().find(|l| l.0 == lang).map_or(&[], |l| l.2)
}

pub fn available(lang: &str) -> bool {
    let f = files(lang);
    !f.is_empty() && dir().is_some_and(|d| f.iter().all(|n| d.join(format!("{n}.dic")).is_file() && d.join(format!("{n}.aff")).is_file()))
}

/// Palavras acrescentadas pela pessoa, uma por linha.
pub fn own_file() -> PathBuf {
    core::data_dir().join("fitxt-dicionario.txt")
}

fn read_own() -> HashSet<String> {
    std::fs::read_to_string(own_file()).unwrap_or_default().lines().map(|l| l.trim_start_matches('\u{feff}').trim().to_lowercase()).filter(|l| !l.is_empty()).collect()
}

type Dicts = Arc<Vec<Dictionary>>;
type Ideas = Arc<Mutex<Option<(String, Vec<String>)>>>;

pub struct Spell {
    load: Arc<Mutex<Option<Result<Vec<Dictionary>, String>>>>,
    dicts: RefCell<Option<Dicts>>,
    own: RefCell<HashSet<String>>,
    own_at: Cell<Option<std::time::SystemTime>>,
    cache: RefCell<HashMap<String, bool>>,
    ideas: Ideas,
    asked: RefCell<String>,
}

fn read(lang: &str) -> Result<Vec<Dictionary>, String> {
    let d = dir().ok_or("a pasta do programa não foi encontrada")?;
    files(lang)
        .iter()
        .map(|n| {
            let get = |e: &str| std::fs::read_to_string(d.join(format!("{n}.{e}"))).map_err(|e| e.to_string());
            Dictionary::new(&get("aff")?, &get("dic")?).map_err(|e| format!("{n}: {e}"))
        })
        .collect()
}

impl Spell {
    pub fn start(ctx: &egui::Context, lang: &str) -> Spell {
        let load: Arc<Mutex<_>> = Arc::default();
        let (slot, l, c) = (load.clone(), lang.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let r = read(&l);
            *slot.lock().unwrap() = Some(r);
            c.request_repaint();
        });
        Spell { load, dicts: Default::default(), own: RefCell::new(read_own()), own_at: Cell::new(own_stamp()), cache: Default::default(), ideas: Default::default(), asked: Default::default() }
    }

    /// Terminou de carregar? O erro sai uma vez só.
    pub fn poll(&self) -> Option<String> {
        match self.load.lock().unwrap().take()? {
            Ok(v) => {
                *self.dicts.borrow_mut() = Some(Arc::new(v));
                None
            }
            Err(e) => Some(e),
        }
    }
    pub fn ready(&self) -> bool {
        self.dicts.borrow().is_some()
    }

    /// A pessoa pode ter mudado o próprio dicionário numa aba.
    pub fn refresh(&self) {
        let now = own_stamp();
        if self.own_at.replace(now) != now {
            *self.own.borrow_mut() = read_own();
            self.cache.borrow_mut().clear();
        }
    }

    pub fn add(&self, word: &str) -> std::io::Result<()> {
        let f = own_file();
        let mut s = std::fs::read_to_string(&f).unwrap_or_default();
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        s += word;
        s.push('\n');
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        crate::save::save(&f, &Rope::from_str(&s), Default::default()).map_err(|e| match e {
            crate::save::Error::Io(e) => e,
            _ => std::io::Error::other("codificação"),
        })?;
        self.own.borrow_mut().insert(word.to_lowercase());
        self.own_at.set(own_stamp());
        self.cache.borrow_mut().clear();
        Ok(())
    }

    pub fn right(&self, word: &str) -> bool {
        if let Some(r) = self.cache.borrow().get(word) {
            return *r;
        }
        let d = self.dicts.borrow();
        let Some(d) = d.as_ref() else { return true };
        let own = self.own.borrow();
        let one = |w: &str| own.contains(&w.to_lowercase()) || d.iter().any(|d| d.check(w));
        // "norte-americano-brasileiro": vale se cada parte vale
        let r = one(word) || word.contains('-') && word.split('-').all(|p| !p.is_empty() && one(p));
        let mut c = self.cache.borrow_mut();
        if c.len() > 200_000 {
            c.clear();
        }
        c.insert(word.into(), r);
        r
    }

    /// Palavras erradas de uma linha, em caracteres contados do começo dela.
    pub fn wrong(&self, line: &str, skip: &dyn Fn(usize) -> bool) -> Vec<Range<usize>> {
        if !self.ready() {
            return vec![];
        }
        words(line).into_iter().filter(|(r, w)| !skip(r.start) && !self.right(w)).map(|x| x.0).collect()
    }

    /// Próximo erro a partir do caractere `from`, dando a volta.
    pub fn next(&self, t: &Rope, from: usize, skip: &dyn Fn(usize) -> bool) -> Next {
        let clock = Instant::now();
        let (n, first) = (t.len_lines(), t.char_to_line(from));
        for i in 0..=n {
            let l = (first + i) % n;
            let start = t.line_to_char(l);
            if t.line(l).len_chars() < 100_000 {
                let s = t.line(l).to_string();
                for r in self.wrong(&s, &|c| skip(start + c)) {
                    let r = start + r.start..start + r.end;
                    if (i > 0 || r.start >= from) && (i < n || r.start < from) {
                        return Next::At(r);
                    }
                }
            }
            if clock.elapsed() > Duration::from_secs(3) {
                return Next::Later(t.line_to_char((l + 1).min(n)) % t.len_chars().max(1));
            }
        }
        Next::None
    }

    /// Sugestões: `None` enquanto são procuradas.
    pub fn ideas(&self, ctx: &egui::Context, word: &str) -> Option<Vec<String>> {
        if self.asked.replace(word.into()) != word {
            *self.ideas.lock().unwrap() = None;
            let (d, slot, w, c) = (self.dicts.borrow().clone()?, self.ideas.clone(), word.to_string(), ctx.clone());
            std::thread::spawn(move || {
                let mut v = vec![];
                for d in d.iter() {
                    let mut x = vec![];
                    d.suggest(&w, &mut x);
                    v.extend(x);
                }
                *slot.lock().unwrap() = Some((w.clone(), rank(&w, v)));
                c.request_repaint();
            });
        }
        self.ideas.lock().unwrap().as_ref().filter(|x| x.0 == word).map(|x| x.1.clone())
    }
}

pub enum Next {
    At(Range<usize>),
    /// Texto grande demais para uma vez só: parou neste caractere.
    Later(usize),
    None,
}

fn own_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(own_file()).and_then(|m| m.modified()).ok()
}

/// Letra sem acento, e com os sons que mais se confundem em português juntos.
fn plain(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'ê' | 'è' | 'ë' => 'e',
        'í' | 'î' | 'ï' => 'i',
        'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ü' | 'û' => 'u',
        'ç' => 'c',
        c => c,
    }
}

/// Como a palavra soa, por alto: "excessão" e "exceção" ficam iguais.
fn sound(w: &str) -> String {
    let c: Vec<char> = w.to_lowercase().chars().collect();
    let mut s = String::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied().map(plain);
        let soft = matches!(next, Some('e' | 'i'));
        let (x, n) = match (c[i], next) {
            ('s', Some('s')) | ('s', Some('c' | 'ç')) => ("s", 2),
            ('c', Some('h')) => ("x", 2),
            ('q', Some('u')) => ("k", 2),
            ('g', Some('u')) => ("g", 2),
            ('ç' | 'z' | 's', _) => ("s", 1),
            ('c', _) => (if soft { "s" } else { "k" }, 1),
            ('g', _) if soft => ("j", 1),
            ('h', _) if i == 0 => ("", 1),
            (o, _) => {
                s.push(plain(o));
                ("", 1)
            }
        };
        s += x;
        i += n;
    }
    s
}

/// Distância entre palavras: trocar só o acento custa pouco.
fn distance(a: &str, b: &str) -> u32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let cost = |x: char, y: char| match (plain(x), plain(y)) {
        _ if x == y => 0,
        (p, q) if p == q => 2,
        ('s' | 'z' | 'c' | 'x', 's' | 'z' | 'c' | 'x') | ('g', 'j') | ('j', 'g') | ('l', 'u') | ('u', 'l') | ('i', 'e') | ('e', 'i') | ('o', 'u') | ('u', 'o') => 6,
        _ => 10,
    };
    let mut rows: Vec<Vec<u32>> = vec![(0..=b.len() as u32).map(|j| j * 10).collect()];
    for i in 1..=a.len() {
        let mut row = vec![i as u32 * 10; b.len() + 1];
        for j in 1..=b.len() {
            row[j] = (rows[i - 1][j] + 10).min(row[j - 1] + 10).min(rows[i - 1][j - 1] + cost(a[i - 1], b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(rows[i - 2][j - 2] + 8);
            }
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// As mais parecidas primeiro. Partir a palavra ao meio sobra para o fim, e só
/// em pedaços que parecem palavras.
fn rank(word: &str, v: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out: Vec<(u32, String)> = vec![];
    let flat = |s: &str| s.replace([' ', '-'], "").to_lowercase();
    for s in v {
        if !seen.insert(s.clone()) {
            continue;
        }
        let split = s.contains(' ') || s.matches('-').count() > word.matches('-').count();
        let d = if split && flat(&s) == flat(word) {
            if s.split([' ', '-']).any(|p| p.chars().count() < 3) {
                continue;
            }
            40
        } else if s.contains(' ') {
            // vem da lista de erros comuns do dicionário ("concerteza")
            1
        } else {
            distance(word, &s).min(if sound(word) == sound(&s) { 5 } else { u32::MAX })
        };
        out.push((d, s));
    }
    out.sort_by_key(|x| x.0);
    out.into_iter().take(7).map(|x| x.1).collect()
}

/// Palavras que valem conferir. Ficam de fora endereços, caminhos, nomes de
/// arquivo, siglas, `nomesAssim`, `nomes_assim` e o que tem número.
fn words(line: &str) -> Vec<(Range<usize>, String)> {
    let c: Vec<char> = line.chars().collect();
    let mut v = vec![];
    let mut i = 0;
    while i < c.len() {
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let end = (i..c.len()).find(|k| c[*k].is_whitespace()).unwrap_or(c.len());
        let chunk = &c[i..end];
        let letter = |k: usize| chunk.get(k).is_some_and(|c| c.is_alphabetic() || matches!(c, '\u{300}'..='\u{36f}'));
        let address = chunk.windows(3).any(|w| w == [':', '/', '/'])
            || chunk.iter().any(|c| matches!(c, '@' | '\\'))
            || chunk.starts_with(&['w', 'w', 'w', '.'])
            || (1..chunk.len()).any(|k| chunk[k] == '.' && letter(k - 1) && letter(k + 1) && chunk[k + 1].is_lowercase());
        let mut k = 0;
        while !address && k < chunk.len() {
            if !(letter(k) || chunk[k].is_ascii_digit() || chunk[k] == '_') {
                k += 1;
                continue;
            }
            let a = k;
            // hífen e apóstrofo valem no meio da palavra
            while k < chunk.len() && (letter(k) || chunk[k].is_ascii_digit() || chunk[k] == '_' || matches!(chunk[k], '-' | '\'' | '’') && k > a && letter(k - 1) && letter(k + 1)) {
                k += 1;
            }
            let w = &chunk[a..k];
            let odd = w.iter().any(|c| c.is_ascii_digit() || *c == '_');
            let latin = w.iter().all(|c| !c.is_alphabetic() || (*c as u32) < 0x250);
            let caps = w.iter().filter(|c| c.is_uppercase()).count();
            let inner = w.windows(2).any(|p| p[0].is_lowercase() && p[1].is_uppercase());
            let count = w.iter().filter(|c| c.is_alphabetic()).count();
            if count >= 2 && !odd && latin && !inner && caps < count {
                v.push((i + a..i + k, w.iter().map(|c| if *c == '’' { '\'' } else { *c }).collect()));
            }
        }
        i = end;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_words_worth_checking() {
        let s = "O João disse-me: \"olá\"! Veja http://site.com.br/erro, a@b.com, leia.txt C:\\pasta\\x IBGE v2 meuNome a_b guarda-chuva… (sim) d'água fim.";
        let w: Vec<_> = words(s).into_iter().map(|x| x.1).collect();
        assert_eq!(w, ["João", "disse-me", "olá", "Veja", "guarda-chuva", "sim", "d'água", "fim"]);
        let c: Vec<char> = s.chars().collect();
        for (r, x) in words(s) {
            assert_eq!(c[r].iter().collect::<String>(), x);
        }
        assert!(words("日本語 привет").is_empty());
    }

    #[test]
    fn best_suggestion_first() {
        let r = |w: &str, v: &[&str]| rank(w, v.iter().map(|s| s.to_string()).collect());
        assert_eq!(r("voce", &["vice", "doce", "você"])[0], "você");
        assert_eq!(r("quizer", &["qui zer", "quiser"]), ["quiser", "qui zer"]);
        assert_eq!(r("concerteza", &["conce rteza", "co ncerteza", "com certeza"]), ["com certeza", "conce rteza"]);
        assert_eq!(r("excessão", &["excesso", "excussão", "exceção"])[0], "exceção");
        assert_eq!(r("lingüiça", &["li ngüiça", "linguiça"]), ["linguiça"]);
    }

    /// `FITXT_PALAVRAS=<arquivo>`, uma por linha: escreve as erradas, para comparar com o Hunspell.
    #[test]
    fn measure() {
        let Ok(v) = std::env::var("FITXT_PALAVRAS") else { return };
        let s = Spell::start(&egui::Context::default(), "pt");
        while !s.ready() {
            assert_eq!(s.poll(), None);
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = std::time::Instant::now();
        let v = std::fs::read_to_string(v).unwrap();
        let bad: Vec<&str> = v.lines().filter(|w| !s.right(w)).collect();
        eprintln!("{} erradas em {:?}", bad.len(), t.elapsed());
        println!("{}", bad.join("\n"));
    }

    /// Precisa dos dicionários: `FILUME_SPELL=<pasta>`.
    #[test]
    fn real_dictionary() {
        if std::env::var_os("FILUME_SPELL").is_none() {
            return;
        }
        let s = Spell::start(&egui::Context::default(), "pt+en");
        while !s.ready() {
            assert_eq!(s.poll(), None);
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = Rope::from_str("Tudo certo aqui.\nUma excessão e um erro concerteza; the world.\n");
        let get = |n: Next| if let Next::At(r) = n { t.slice(r.clone()).to_string() } else { String::new() };
        assert_eq!(get(s.next(&t, 0, &|_| false)), "excessão");
        assert_eq!(get(s.next(&t, 25, &|_| false)), "concerteza");
        assert_eq!(get(s.next(&t, 60, &|_| false)), "excessão");
        assert!(matches!(s.next(&t, 0, &|_| true), Next::None));
        for (w, best) in [("excessão", "exceção"), ("voce", "você"), ("concerteza", "com certeza"), ("wrold", "world")] {
            let v = loop {
                if let Some(v) = s.ideas(&egui::Context::default(), w) {
                    break v;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(v[0], best, "{v:?}");
        }
    }
}
