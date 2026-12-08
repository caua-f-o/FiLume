//! render in.pdf página dpi saida.png — confere visualmente o resultado.
use filume_core::{ImageFormat, PdfDoc};
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = PdfDoc::open(Path::new(&a[1]), None).expect("abrir");
    let img = d.render_dpi(a[2].parse().unwrap(), a[3].parse().unwrap()).expect("render");
    img.save(Path::new(&a[4]), ImageFormat::Png, 0).expect("salvar");
}
