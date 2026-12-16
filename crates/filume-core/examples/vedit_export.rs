//! Exporta um projeto do editor pela linha de comando (para testes):
//! `cargo run -p filume-core --example vedit_export -- projeto.fimotion saida.mp4 [lado-menor]`
use filume_core::vedit::render::{export, ExportOptions};
use filume_core::vedit::Project;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.len() < 2 {
        eprintln!("uso: vedit_export projeto.fimotion saida.mp4 [lado-menor]");
        std::process::exit(2);
    }
    filume_core::vedit::engine().expect("motor de vídeo");
    let p = Project::load(std::path::Path::new(&a[0])).expect("projeto");
    let o = ExportOptions {
        path: a[1].clone().into(),
        short_side: a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
        fps: None,
        hevc: false,
        crf: 22,
        speed: 1,
        audio_kbps: 160,
        audio_only: a[1].ends_with(".m4a"),
        range: None,
        chapters: true,
        loudness: None,
        cap: Default::default(),
    };
    let t = std::time::Instant::now();
    let ok = export(&p, &o, |_| true).expect("exportação");
    println!("ok={ok} em {:.1}s", t.elapsed().as_secs_f64());
}
