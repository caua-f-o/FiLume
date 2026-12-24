//! Buscar na pasta: uma linha de execução percorre as pastas e algumas outras
//! leem os arquivos. Os resultados chegam aos poucos, em ordem de caminho.

use crate::doc;
use crate::search::Query;
use crate::side::order;
use regex::Regex;
use ropey::Rope;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};

/// Arquivo maior que isto fica de fora (e é contado).
const MAX_FILE: u64 = 256 << 20;
const MAX_HITS: usize = 50_000;
const MAX_PER_FILE: usize = 2_000;
/// Pastas que guardam cópias e peças de programas, não textos da pessoa.
const SKIP: &[&str] = &[".git", ".svn", ".hg", "node_modules", "__pycache__", "$RECYCLE.BIN", "System Volume Information"];

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// Linha (de 0) e trecho, em bytes, no texto do arquivo.
    pub line: usize,
    pub at: usize,
    pub len: usize,
    pub text: String,
    /// Onde a ocorrência está em `text`.
    pub mark: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct FileHits {
    pub path: PathBuf,
    /// Pasta, contada da que está sendo buscada.
    pub dir: String,
    pub name: String,
    pub hits: Vec<Hit>,
    pub more: bool,
}

#[derive(Default)]
struct Shared {
    news: Vec<FileHits>,
}

#[derive(Default)]
struct Counts {
    seen: AtomicUsize,
    hits: AtomicUsize,
    large: AtomicUsize,
    failed: AtomicUsize,
    cloud: AtomicUsize,
    /// Linhas de execução que ainda trabalham.
    running: AtomicUsize,
}

pub struct Search {
    pub files: Vec<FileHits>,
    pub total: usize,
    pub done: bool,
    /// Aumenta quando chega novidade.
    pub rev: u64,
    shared: Arc<Mutex<Shared>>,
    counts: Arc<Counts>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// `*.txt; *.md; !rascunho*`: sem curinga, basta o nome conter o pedaço.
pub struct Names {
    yes: Vec<Vec<char>>,
    no: Vec<Vec<char>>,
}

impl Names {
    pub fn new(s: &str) -> Names {
        let (mut yes, mut no) = (vec![], vec![]);
        for p in s.split([';', ',']).map(str::trim).filter(|p| !p.is_empty()) {
            let (v, p) = match p.strip_prefix('!') {
                Some(p) => (&mut no, p.trim()),
                None => (&mut yes, p),
            };
            let p = p.to_lowercase();
            v.push(if p.contains(['*', '?']) { p } else { format!("*{p}*") }.chars().collect());
        }
        Names { yes, no }
    }
    pub fn accepts(&self, name: &str) -> bool {
        let n: Vec<char> = name.to_lowercase().chars().collect();
        (self.yes.is_empty() || self.yes.iter().any(|p| glob(p, &n))) && !self.no.iter().any(|p| glob(p, &n))
    }
}

fn glob(p: &[char], s: &[char]) -> bool {
    let (mut i, mut j) = (0, 0);
    let mut back = None;
    while j < s.len() {
        if i < p.len() && p[i] == '*' {
            back = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == s[j]) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((a, b)) = back {
            back = Some((a, b + 1));
            (i, j) = (a + 1, b + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Começo da linha, contada como o editor conta: `\n`, `\r\n` ou `\r`.
struct Lines<'a> {
    s: &'a [u8],
    at: usize,
    line: usize,
    start: usize,
}

impl Lines<'_> {
    fn go(&mut self, to: usize) {
        while self.at < to {
            let c = self.s[self.at];
            self.at += 1;
            if c == b'\n' || c == b'\r' && self.s.get(self.at) != Some(&b'\n') {
                self.line += 1;
                self.start = self.at;
            }
        }
    }
}

/// Trecho da linha em volta da ocorrência, sem o recuo.
fn snippet(s: &str, start: usize, m: &Range<usize>) -> (String, Range<usize>) {
    let end = s[m.start..].find(['\n', '\r']).map_or(s.len(), |e| m.start + e);
    let cut = |mut p: usize| {
        while !s.is_char_boundary(p) {
            p -= 1;
        }
        p
    };
    let ink = start + s[start..m.start].len() - s[start..m.start].trim_start().len();
    let a = if m.start - ink > 60 { cut(m.start - 40) } else { ink };
    let b = if end - m.start > 260 { cut(m.start + 260) } else { end };
    let lead = if a > ink { "…" } else { "" };
    let text = format!("{lead}{}", &s[a..b]).replace('\t', " ");
    let k = lead.len();
    let e = m.end.min(b).max(m.start);
    (text, m.start - a + k..e - a + k)
}

pub fn find_in(s: &str, re: &Regex, max: usize) -> (Vec<Hit>, bool) {
    let mut l = Lines { s: s.as_bytes(), at: 0, line: 0, start: 0 };
    let mut v = vec![];
    for m in re.find_iter(s).filter(|m| !m.is_empty()) {
        if v.len() >= max {
            return (v, true);
        }
        l.go(m.start());
        let (text, mark) = snippet(s, l.start, &m.range());
        v.push(Hit { line: l.line, at: m.start(), len: m.len(), text, mark });
    }
    (v, false)
}

/// Arquivo que só existe na nuvem (OneDrive): ler faria baixar.
fn in_cloud(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS
        m.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

fn walk(root: &Path, names: &Names, tx: SyncSender<PathBuf>, k: &Counts, cancel: &AtomicBool) {
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(r) = std::fs::read_dir(&d) else {
            k.failed.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let mut dirs = vec![];
        for e in r.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            // atalhos de pasta podem dar voltas: não são seguidos
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if t.is_dir() {
                if !SKIP.iter().any(|s| name.eq_ignore_ascii_case(s)) {
                    dirs.push(e.path());
                }
            } else if names.accepts(&name) && (t.is_file() || e.path().is_file()) && tx.send(e.path()).is_err() {
                return;
            }
        }
        dirs.sort_by(|a, b| b.cmp(a));
        todo.extend(dirs);
    }
}

type Open = HashMap<PathBuf, Rope>;

fn look(p: &Path, re: &Regex, open: &Open, k: &Counts) -> Option<(Vec<Hit>, bool)> {
    if let Some(r) = open.get(p) {
        return Some(find_in(&r.to_string(), re, MAX_PER_FILE));
    }
    let m = std::fs::metadata(p).ok();
    if m.as_ref().is_some_and(in_cloud) {
        k.cloud.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if m.is_some_and(|m| m.len() > MAX_FILE) {
        k.large.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    match doc::read_text(p) {
        Ok(Some(b)) => Some(match b {
            Ok(s) => find_in(&s, re, MAX_PER_FILE),
            Err(b) => find_in(&doc::decode(&b), re, MAX_PER_FILE),
        }),
        Ok(None) => None,
        Err(_) => {
            k.failed.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
}

impl Search {
    /// `open`: arquivos com alterações por salvar; vale o texto da aba.
    pub fn start(ctx: &egui::Context, root: &Path, names: &str, q: &Query, open: Open) -> Result<Search, String> {
        let re = q.compile()?;
        let (shared, counts, cancel): (Arc<Mutex<Shared>>, Arc<Counts>, Arc<AtomicBool>) = Default::default();
        let (tx, rx) = sync_channel::<PathBuf>(256);
        let rx = Arc::new(Mutex::new(rx));
        let open = Arc::new(open);
        let n = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 6);
        counts.running.store(n, Ordering::Relaxed);
        {
            let (root, names, k, c) = (root.to_path_buf(), Names::new(names), counts.clone(), cancel.clone());
            std::thread::spawn(move || walk(&root, &names, tx, &k, &c));
        }
        for _ in 0..n {
            let (rx, re, open, k, c, s, ctx, root) = (rx.clone(), re.clone(), open.clone(), counts.clone(), cancel.clone(), shared.clone(), ctx.clone(), root.to_path_buf());
            std::thread::spawn(move || {
                worker(&rx, &re, &open, &k, &c, &s, &ctx, &root);
                k.running.fetch_sub(1, Ordering::Release);
                ctx.request_repaint();
            });
        }
        Ok(Search { files: vec![], total: 0, done: false, rev: 0, shared, counts, cancel })
    }

    pub fn poll(&mut self) {
        if self.done {
            return;
        }
        // antes de esvaziar: o que chegar depois disto fica para o próximo quadro
        let done = self.counts.running.load(Ordering::Acquire) == 0;
        let v = std::mem::take(&mut self.shared.lock().unwrap().news);
        for f in v {
            self.total += f.hits.len();
            let i = self.files.partition_point(|x| order(&x.dir, &f.dir).then_with(|| order(&x.name, &f.name)).is_lt());
            self.files.insert(i, f);
            self.rev += 1;
        }
        self.done = done;
    }

    /// Para por aqui; o que já foi achado fica.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn full(&self) -> bool {
        self.total >= MAX_HITS
    }
    pub fn seen(&self) -> usize {
        self.counts.seen.load(Ordering::Relaxed)
    }
    /// O que ficou de fora, para quem busca não achar que não existe.
    pub fn left_out(&self) -> Option<String> {
        let g = |n: &AtomicUsize| n.load(Ordering::Relaxed);
        let mut v = vec![];
        for (n, what) in [(g(&self.counts.large), "com mais de 256 MB"), (g(&self.counts.cloud), "só na nuvem"), (g(&self.counts.failed), "sem acesso")] {
            if n > 0 {
                v.push(format!("{n} {what}"));
            }
        }
        (!v.is_empty()).then(|| format!("Fora da busca: {}", v.join(", ")))
    }
}

#[allow(clippy::too_many_arguments)]
fn worker(rx: &Mutex<Receiver<PathBuf>>, re: &Regex, open: &Open, k: &Counts, cancel: &AtomicBool, s: &Mutex<Shared>, ctx: &egui::Context, root: &Path) {
    loop {
        let Ok(p) = rx.lock().unwrap().recv() else { return };
        if cancel.load(Ordering::Relaxed) || k.hits.load(Ordering::Relaxed) >= MAX_HITS {
            return;
        }
        k.seen.fetch_add(1, Ordering::Relaxed);
        let Some((hits, more)) = look(&p, re, open, k).filter(|h| !h.0.is_empty()) else { continue };
        k.hits.fetch_add(hits.len(), Ordering::Relaxed);
        let dir = p.parent().and_then(|d| d.strip_prefix(root).ok()).map(|d| d.display().to_string()).unwrap_or_default();
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        s.lock().unwrap().news.push(FileHits { path: p, dir, name, hits, more });
        ctx.request_repaint_after(std::time::Duration::from_millis(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_patterns() {
        let n = Names::new("*.txt; *.MD, nota; !*velho*");
        for (s, ok) in [("a.txt", true), ("LEIA.md", true), ("minha nota.log", true), ("a.txt.bak", false), ("velho.txt", false), ("x.rs", false)] {
            assert_eq!(n.accepts(s), ok, "{s}");
        }
        assert!(Names::new(" ; ").accepts("qualquer"));
        assert!(Names::new("a?c*").accepts("abcde") && !Names::new("a?c").accepts("abcd"));
    }

    #[test]
    fn lines_and_snippets_match_the_editor() {
        let s = "um\r\n\tdois alvo\rtrês\n".to_string() + &"é".repeat(300) + "ALVO" + &"ç".repeat(400) + "\nalvo";
        let q = Query { text: "alvo".into(), ..Default::default() };
        let (v, more) = find_in(&s, &q.compile().unwrap(), 10);
        let r = Rope::from_str(&s);
        assert_eq!((v.len(), more), (3, false));
        for h in &v {
            assert_eq!(h.line, r.byte_to_line(h.at));
            assert_eq!(h.text[h.mark.clone()].to_lowercase(), "alvo");
        }
        assert_eq!(v[0].text, "dois alvo");
        assert!(v[1].text.starts_with('…') && v[1].text.len() < 700);
        assert!(find_in(&s, &q.compile().unwrap(), 2).1);
    }

    /// `FITXT_GREP="pasta|texto"`: total, arquivos e tempo, para comparar com o grep.
    #[test]
    fn measure() {
        let Ok(v) = std::env::var("FITXT_GREP") else { return };
        let (d, t) = v.split_once('|').unwrap();
        let clock = std::time::Instant::now();
        let mut s = Search::start(&egui::Context::default(), Path::new(d), "", &Query { text: t.into(), case: true, ..Default::default() }, HashMap::new()).unwrap();
        while !s.done {
            s.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        eprintln!("{} ocorrências, {} arquivos de {}, {:?}, {:?}", s.total, s.files.len(), s.seen(), clock.elapsed(), s.left_out());
        for f in &s.files {
            for h in &f.hits {
                println!("{}:{}", f.path.display(), h.line + 1);
            }
        }
    }

    #[test]
    fn searches_a_folder() {
        let d = std::env::temp_dir().join(format!("fitxt-grep-{}", std::process::id()));
        let w = |n: &str, b: &[u8]| {
            let p = d.join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        w("a.txt", "Coração\n".as_bytes());
        w("sub/b.txt", &encoding_rs::WINDOWS_1252.encode("um\ncoração e coração").0);
        w("sub/c.log", &"coração".encode_utf16().flat_map(|c| c.to_le_bytes()).fold(vec![0xFF, 0xFE], |mut v, b| { v.push(b); v }));
        w("sub/d.bin", b"cora\0\0\0\x01");
        w(".git/e.txt", "coração".as_bytes());
        w("sub/aberto.txt", b"nada");
        let q = Query { text: "coração".into(), ..Default::default() };
        let run = |names: &str| {
            let open = HashMap::from([(d.join("sub/aberto.txt"), Rope::from_str("não salvo: coração"))]);
            let mut s = Search::start(&egui::Context::default(), &d, names, &q, open).unwrap();
            for _ in 0..500 {
                s.poll();
                if s.done {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(s.done);
            s.files.iter().map(|f| (f.name.clone(), f.hits.len())).collect::<Vec<_>>()
        };
        let all = [("a.txt", 1), ("aberto.txt", 1), ("b.txt", 2), ("c.log", 1)].map(|x| (x.0.to_string(), x.1));
        assert_eq!(run(""), all);
        assert_eq!(run("*.log"), all[3..]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
