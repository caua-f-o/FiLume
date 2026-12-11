//! Remove o fundo pela linha de comando (teste do recorte com IA).
//! Uso: matte_probe <entrada> <saída.png> [máscara.png] [máscara-crua.png]
use filume_core::matte;
use filume_core::upscale::Device;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("uso: matte_probe <entrada> <saída.png> [máscara.png]");
        std::process::exit(2);
    }
    let p = filume_core::photo::load(std::path::Path::new(&a[1]), 1 << 15).expect("abrir");
    let f = &p.frames[0];
    println!("disponível: {} · {}×{}", matte::available(), f.width, f.height);
    let t = Instant::now();
    let (alpha, dev) = matte::predict(&f.rgba, f.width, f.height, Device::Auto, 0).expect("recorte");
    println!("máscara em {:.2}s ({dev})", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let out = matte::foreground(&f.rgba, f.width, f.height, &alpha).expect("cor");
    println!("cor de borda em {:.2}s", t.elapsed().as_secs_f64());
    filume_core::Image::from_rgba(f.width, f.height, &out)
        .unwrap()
        .save(std::path::Path::new(&a[2]), filume_core::ImageFormat::Png, 90)
        .unwrap();
    if let Some(m) = a.get(3) {
        let g: Vec<u8> = alpha.iter().flat_map(|&v| [v, v, v, 255]).collect();
        filume_core::Image::from_rgba(f.width, f.height, &g)
            .unwrap()
            .save(std::path::Path::new(m), filume_core::ImageFormat::Png, 90)
            .unwrap();
    }
}
