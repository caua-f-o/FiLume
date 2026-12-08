fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    filume_core::pdf_init().unwrap();
    let d = filume_core::PdfDoc::open(std::path::Path::new(&a[0]), None).unwrap();
    let t = d.page_text(a[1].parse().unwrap()).unwrap();
    let s: String = t.iter().map(|c| c.ch).collect();
    println!("{s}");
}
