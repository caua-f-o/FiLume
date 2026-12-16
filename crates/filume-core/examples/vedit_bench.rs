//! Exporta um vídeo sozinho num projeto (1080p) para medir o tamanho:
//! `vedit_bench <vídeo> <saída.mp4> <crf> [segundos] [h265] [cap=<kbps 1080p30>,<granulado>]`
use filume_core::vedit::project::{ItemKind, Project, SEC};
use filume_core::vedit::render::{export, ExportOptions, RateCap};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    filume_core::vedit::engine().expect("motor de vídeo");
    let secs: i64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);
    let hevc = a.iter().any(|s| s == "h265");
    let mut p = Project::new("bench");
    p.canvas.width = 1920;
    p.canvas.height = 1080;
    let asset = p.import(std::path::Path::new(&a[0])).unwrap();
    let mut c = p.item_for_asset(asset, 0).unwrap();
    if let ItemKind::Media { src_out, .. } = &mut c.kind {
        *src_out = (*src_out).min(secs * SEC);
    }
    p.place(c, 0);
    let o = ExportOptions {
        path: a[1].clone().into(),
        short_side: 0,
        fps: None,
        hevc,
        crf: a[2].parse().unwrap(),
        speed: 1,
        audio_kbps: 192,
        audio_only: false,
        range: None,
        chapters: false,
        loudness: None,
        cap: a
            .iter()
            .find_map(|s| s.strip_prefix("cap="))
            .map(|v| {
                let (k, d) = v.split_once(',').unwrap_or((v, "0"));
                RateCap { kbps_1080p30: k.parse().unwrap(), denoise: d.parse().unwrap() }
            })
            .unwrap_or_default(),
    };
    let t = std::time::Instant::now();
    export(&p, &o, |_| true).expect("exportação");
    let b = std::fs::metadata(&a[1]).unwrap().len();
    println!("{{\"bytes\":{b},\"secs\":{:.1}}}", t.elapsed().as_secs_f64());
}
