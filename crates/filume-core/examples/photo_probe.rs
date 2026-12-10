//! Abre cada imagem passada e mostra formato, tamanho e quadros (teste do FiIMG).
fn main() {
    for a in std::env::args().skip(1) {
        let p = std::path::Path::new(&a);
        let t = std::time::Instant::now();
        match filume_core::photo::load(p, 4096) {
            Ok(ph) => {
                let f = &ph.frames[0];
                let px = &f.rgba[0..4];
                println!(
                    "OK  {:<12} {:<6} {}x{} quadro {}x{} n={} {:?} px0={:?} {:.0}ms",
                    p.file_name().unwrap().to_string_lossy(), ph.format, ph.width, ph.height, f.width, f.height, ph.frames.len(), ph.note, px,
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            Err(e) => println!("ERR {:<12} {e}", p.file_name().unwrap().to_string_lossy()),
        }
    }
}
