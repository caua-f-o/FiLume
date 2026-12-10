//! Amplia imagens pela linha de comando (teste do motor de IA).
//! Uso: upscale_probe <foto|ilustracao|rapido> <escala> <entrada> <saída.png> [ruído 0..1] [cpu] [bloco]
use filume_core::upscale::{self, Device, Model, Options};
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("uso: upscale_probe <foto|ilustracao|rapido> <escala> <entrada> <saída.png> [ruído] [cpu] [bloco]");
        std::process::exit(2);
    }
    let model = match a[1].as_str() {
        "foto" => Model::Photo,
        "ilustracao" => Model::Illustration,
        _ => Model::Fast,
    };
    let scale: f64 = a[2].parse().unwrap();
    let p = filume_core::photo::load(std::path::Path::new(&a[3]), 1 << 15).expect("abrir");
    let f = &p.frames[0];
    let mut o = Options::new(model, (f.width as f64 * scale).round() as u32, (f.height as f64 * scale).round() as u32);
    if let Some(d) = a.get(5) {
        o.denoise = d.parse().unwrap();
    }
    if a.get(6).map(|s| s == "cpu").unwrap_or(false) {
        o.device = Device::Cpu;
    }
    if let Some(t) = a.get(7) {
        o.tile = t.parse().unwrap();
    }
    println!("motor: {:?} · placas: {:?}", upscale::engine(), upscale::gpus());
    let t = Instant::now();
    let mut last = 0;
    let r = upscale::upscale_rgba(&f.rgba, f.width, f.height, &o, |x| {
        let pc = (x * 100.0) as i32;
        if pc / 10 != last / 10 {
            eprint!("{pc}% ");
            last = pc;
        }
        true
    })
    .expect("ampliar")
    .expect("cancelado");
    eprintln!();
    println!(
        "{}x{} -> {}x{} em {:.2}s · {} · bloco {} · {} blocos",
        f.width, f.height, o.width, o.height, t.elapsed().as_secs_f64(), r.1.device, r.1.tile, r.1.tiles
    );
    image::save_buffer(&a[4], &r.0, o.width, o.height, image::ColorType::Rgba8).expect("salvar");
}
