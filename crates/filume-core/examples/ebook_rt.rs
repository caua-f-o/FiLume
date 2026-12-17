//! ebook_rt <entrada.epub|.mobi|.html> <saida.epub|.mobi|.html>
use filume_core::convert::ebook::{self, epub, mobi};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&a[1]).unwrap();
    let work = std::env::temp_dir().join("ebook_rt");
    std::fs::create_dir_all(&work).unwrap();
    let mut p = |_f: f64| true;
    let t = std::time::Instant::now();
    let book = if data.len() > 68 && (&data[60..68] == b"BOOKMOBI" || &data[60..68] == b"TEXtREAd") {
        mobi::read(&data, &work, &mut p)
    } else if data.starts_with(b"PK") {
        epub::read(&data, &work, &mut p)
    } else {
        Ok(ebook::from_html_page(&String::from_utf8_lossy(&data), "x", &work))
    };
    let book = match book { Ok(b) => b, Err(e) => { eprintln!("ERRO leitura: {e}"); std::process::exit(2) } };
    eprintln!("lido em {:?}: título={:?} autores={:?} lang={:?} caps={} imgs={} toc={} capa={:?} chars={} notas={:?}",
        t.elapsed(), book.meta.title, book.meta.authors, book.meta.language, book.chapters.len(), book.images.len(), book.toc.len(), book.cover, book.text_chars(), book.notes);
    for e in book.toc.iter().take(12) { eprintln!("  toc {} {:?} -> {}", e.depth, e.title, e.target); }
    let out = &a[2];
    let bytes = if out.ends_with(".epub") { epub::write(&book) } else if out.ends_with(".mobi") { mobi::write(&book) } else { Ok(ebook::to_html_page(&book, true).into_bytes()) };
    match bytes { Ok(b) => { std::fs::write(out, b).unwrap(); eprintln!("gravado {out}"); } Err(e) => { eprintln!("ERRO escrita: {e}"); std::process::exit(3) } }
}
