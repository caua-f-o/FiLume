//! Teste do motor de compressão: compress <entrada.pdf> <saída.pdf> [nível 0-3]
use filume_core::{compress, human_size};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("uso: compress <entrada.pdf> <saída.pdf> [nível 0-3]");
        std::process::exit(2);
    }
    let level = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(1);
    let o = compress::preset(level);
    let t = std::time::Instant::now();
    match compress::pdf(Path::new(&a[1]), Path::new(&a[2]), None, &o, |_, _| {}) {
        Ok(s) => println!(
            "{} -> {} ({:.1}%) · imagens {}/{} (P&B {}) · duplicatas {} · original mantido {} · {:.2}s",
            human_size(s.in_bytes as u64),
            human_size(s.out_bytes as u64),
            100.0 * (1.0 - s.out_bytes as f64 / s.in_bytes.max(1) as f64),
            s.images_changed,
            s.images_total,
            s.images_bitonal,
            s.duplicates_removed,
            s.kept_original,
            t.elapsed().as_secs_f64()
        ),
        Err(e) => {
            eprintln!("erro: {e}");
            std::process::exit(1);
        }
    }
}
