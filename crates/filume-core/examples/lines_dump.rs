//! lines_dump in.pdf — uma linha por linha de texto: página, linha de base, x0, x1, tamanho, texto.
use filume_core::edit::Session;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let ses = Session::open(std::path::Path::new(&a[1]), None).expect("abrir");
    for page in 0..ses.page_count() {
        let (info, blocks) = ses.blocks(page).unwrap();
        for b in &blocks {
            let text: Vec<char> = b.text().chars().collect();
            let mut at = 0usize;
            for l in &b.layout.lines {
                let t: String = text.get(at..(at + l.chars).min(text.len())).map(|s| s.iter().collect()).unwrap_or_default();
                at += l.chars + l.sep;
                println!("{page}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}", l.base * info.height, l.x0 * info.width, l.x1 * info.width, l.size, t.replace('\t', " "));
            }
        }
    }
}
