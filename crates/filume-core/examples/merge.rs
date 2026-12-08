//! merge saida.pdf entrada1.pdf[@1-3] entrada2.pdf ... [--sem-marcadores] [--branco]
use filume_core::merge;
use std::path::PathBuf;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(&a[0]);
    let mut o = merge::Options { bookmark_per_file: 1, keep_bookmarks: 1, keep_forms: 1, blank_after_odd: 0 };
    let mut inputs = Vec::new();
    for s in &a[1..] {
        match s.as_str() {
            "--sem-marcadores" => o.bookmark_per_file = 0,
            "--branco" => o.blank_after_odd = 1,
            "--sem-formularios" => o.keep_forms = 0,
            _ => {
                let (p, r) = s.split_once('@').unwrap_or((s, ""));
                let n = filume_core::PdfDoc::open(std::path::Path::new(p), None).map(|d| d.page_count()).unwrap_or(9999);
                inputs.push(merge::Input { path: p.into(), pages: merge::parse_ranges(r, n).unwrap(), ..Default::default() });
            }
        }
    }
    let t = std::time::Instant::now();
    match merge::pdf(&inputs, &out, &o, |_, _| {}) {
        Ok(s) => println!(
            "{} arquivos, {} páginas ({} em branco), {} marcadores, {} campos, {} · {:.2}s",
            s.files, s.pages, s.blank_pages, s.bookmarks, s.fields, filume_core::human_size(s.out_bytes as u64), t.elapsed().as_secs_f32()
        ),
        Err(e) => println!("erro: {e}"),
    }
}
