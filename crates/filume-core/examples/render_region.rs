//! render_region in.pdf página x0 y0 x1 y1 w h saida.png
//! Trecho em 1/100 mm a partir do canto superior esquerdo da página exibida,
//! renderizado exatamente em w × h pixels (teste do EMF em tools/test_extract.py).
use filume_core::{ImageFormat, PdfDoc};
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = PdfDoc::open(Path::new(&a[1]), None).expect("abrir");
    let page: usize = a[2].parse().unwrap();
    let (pw, ph) = d.page_size(page).unwrap();
    let mm = |v: &str| v.parse::<f64>().unwrap() / 2540.0 * 72.0; // -> pontos
    let (x0, y0, x1, y1) = (mm(&a[3]), mm(&a[4]), mm(&a[5]), mm(&a[6]));
    let w: f64 = a[7].parse().unwrap(); // altura: o comparador ajusta (a[8])
    let dpi = w / ((x1 - x0) / 72.0);
    let img = d
        .render_region(page, [(x0 / pw) as f32, (y0 / ph) as f32, (x1 / pw) as f32, (y1 / ph) as f32], dpi, false, false)
        .expect("render");
    img.save(Path::new(&a[9]), ImageFormat::Png, 0).expect("salvar");
}
