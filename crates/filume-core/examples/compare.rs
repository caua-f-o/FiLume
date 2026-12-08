//! Compara dois PDFs e lista as diferenças.
//! uso: compare ANTIGO.pdf NOVO.pdf [--fast|--high] [--low|--sensitive] [--no-visual] [--quiet]
use filume_core::compare::{self, Input, Options, Quality, Sensitivity};
use std::path::PathBuf;

static mut LAST: usize = 0;
static T0: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

fn main() {
    let _ = *T0;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if files.len() < 2 {
        eprintln!("uso: compare ANTIGO.pdf NOVO.pdf [--fast|--high] [--low|--sensitive] [--no-visual] [--quiet]");
        std::process::exit(2);
    }
    let has = |f: &str| args.iter().any(|a| a == f);
    let mut o = Options::default();
    if has("--fast") { o.quality = Quality::Fast }
    if has("--high") { o.quality = Quality::High }
    if has("--low") { o.sensitivity = Sensitivity::Low }
    if has("--sensitive") { o.sensitivity = Sensitivity::High }
    if has("--no-visual") { o.visual = false }
    filume_core::pdf_init().expect("pdfium");
    let (a, b) = (PathBuf::from(files[0]), PathBuf::from(files[1]));
    if let Some(p) = args.iter().position(|x| x == "--chars") {
        let n: usize = args[p + 1].parse().unwrap();
        let d = filume_core::PdfDoc::open(&a, None).unwrap();
        let (cs, fonts) = d.page_rich_text(n - 1).unwrap();
        for c in cs.iter().take(400) { println!("{:?} {:?} {} {:08X} {} {}", c.ch, c.rect, c.size, c.color, c.weight, fonts.get(c.font as usize).cloned().unwrap_or_default()); }
        return;
    }
    let r = compare::run(Input { path: &a, password: None }, Input { path: &b, password: None }, &o, &mut |f, m| { if has("--time") { let k = m.split(':').next().unwrap_or(m).to_string(); unsafe { if LAST != k.len() as usize * 31 + k.chars().next().map(|c| c as usize).unwrap_or(0) { LAST = k.len() * 31 + k.chars().next().map(|c| c as usize).unwrap_or(0); eprintln!("{:7.2}s {:5.1}% {}", T0.elapsed().as_secs_f64(), f * 100.0, k); } } } true }).unwrap_or_else(|e| {
        eprintln!("erro: {e}");
        std::process::exit(1)
    });
    if !has("--quiet") {
        for c in &r.changes {
            let pg = |p: Option<usize>| p.map(|x| (x + 1).to_string()).unwrap_or("-".into());
            if has("--rects") { println!("      A{:?} B{:?}", c.rects_a, c.rects_b); }
            println!("[par {:>3}] A{:>3} B{:>3} {:<18} {} | {:?} -> {:?}", c.pair, pg(c.page_a), pg(c.page_b), c.kind.label(), c.detail,
                c.text_a.chars().take(60).collect::<String>(), c.text_b.chars().take(60).collect::<String>());
        }
    }
    let cats: Vec<String> = compare::Category::ALL.iter().map(|c| format!("{} {}", c.label(), r.count(*c))).collect();
    println!("páginas {} x {} | pares {} | idênticas {} | refluxo {} | renderizadas {} | palavras {} x {} | {} mudanças: {} | {:.2} s",
        r.pages_a, r.pages_b, r.pairs.len(), r.stats.identical_pages, r.stats.reflowed_pages, r.stats.rendered_pairs, r.stats.words_a, r.stats.words_b,
        r.changes.len(), cats.join(", "), r.stats.seconds);
}
