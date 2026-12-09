//! Ferramenta de teste do Dividir vídeo:
//!   vsplit probe <vídeo>
//!   vsplit run <vídeo> <pasta> exato|chave <corte_s> [<corte_s>...]
//!   vsplit snap <vídeo> <t_s>...
//! Imprime JSON simples (uma linha por parte).
use filume_core::vsplit;
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("probe") => {
            let i = vsplit::probe(Path::new(&a[2])).unwrap_or_else(|e| panic!("{e}"));
            println!(
                "{{\"duration\":{},\"method\":\"{:?}\",\"vcodec\":\"{}\",\"ext_exact\":\"{}\",\"ext_fast\":\"{}\",\"key_interval\":{:.3},\"reorder\":{}}}",
                i.duration, i.method, i.vcodec, i.ext_exact, i.ext_fast, i.key_interval, i.reorder
            );
        }
        Some("snap") => {
            let t: Vec<i64> = a[3..].iter().map(|x| (x.parse::<f64>().unwrap() * 1e6).round() as i64).collect();
            println!("{:?}", vsplit::snap(Path::new(&a[2]), &t).unwrap());
        }
        Some("run") => {
            let input = Path::new(&a[2]);
            let dir = Path::new(&a[3]);
            let keys = a[4] == "chave";
            let info = vsplit::probe(input).unwrap_or_else(|e| panic!("{e}"));
            let cuts: Vec<i64> = a[5..].iter().map(|x| (x.parse::<f64>().unwrap() * 1e6).round() as i64).collect();
            let mut ranges = vsplit::plan(info.duration, &vsplit::Mode::At(cuts)).unwrap();
            if keys {
                ranges = vsplit::snap_ranges(input, info.duration, &ranges).unwrap();
            }
            let total = ranges.len();
            let parts: Vec<vsplit::Part> = ranges
                .iter()
                .enumerate()
                .map(|(i, r)| vsplit::Part {
                    start: r.start,
                    end: r.end,
                    name: vsplit::name("parte[FILENUMBER##]", "x", i + 1, total, r.start, r.end_or(info.duration), None, info.ext(keys), ""),
                })
                .collect();
            let t = std::time::Instant::now();
            let out = vsplit::run(input, dir, &parts, keys, true, |_, _| true).unwrap_or_else(|e| panic!("{e}"));
            let secs = t.elapsed().as_secs_f64();
            let done = match out {
                vsplit::Outcome::Done(d) => d,
                vsplit::Outcome::Cancelled(_) => panic!("cancelado"),
            };
            for (p, d) in parts.iter().zip(&done) {
                println!(
                    "{{\"name\":\"{}\",\"start\":{},\"end\":{},\"bytes\":{},\"copied\":{},\"encoded\":{}}}",
                    p.name,
                    p.start,
                    p.end.unwrap_or(-1),
                    d.bytes,
                    d.frames_copied,
                    d.frames_encoded
                );
            }
            eprintln!("tempo: {secs:.2}s");
        }
        _ => eprintln!("uso: vsplit probe|run|snap ..."),
    }
}
