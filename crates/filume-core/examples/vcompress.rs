//! Ferramenta de teste do Comprimir vídeo:
//!   vcompress est <vídeo> <opções>
//!   vcompress run <vídeo> <saída> <opções>
//! opções: h264|h265  lvl=<0-3> | q=<crf> | size=<MB>  h=<altura>  fps=<n>  speed=<0-2>  a=<kbps|0|-1>
use filume_core::vcompress::{self, Codec, Settings, Target};
use std::path::Path;
use std::time::Instant;

fn parse(args: &[String]) -> Settings {
    let mut s = Settings { level: None, ..Settings::default() };
    let mut lvl = None;
    for a in args {
        let (k, v) = a.split_once('=').unwrap_or((a.as_str(), ""));
        match k {
            "h264" => s.codec = Codec::H264,
            "h265" => s.codec = Codec::H265,
            "q" => s.target = Target::Quality(v.parse().unwrap()),
            "size" => s.target = Target::Size((v.parse::<f64>().unwrap() * 1024.0 * 1024.0) as u64),
            "h" => s.max_height = v.parse().unwrap(),
            "fps" => s.max_fps = v.parse().unwrap(),
            "speed" => s.speed = v.parse().unwrap(),
            "a" => s.audio_kbps = v.parse().unwrap(),
            "lvl" => lvl = Some(v.parse::<usize>().unwrap()),
            _ => panic!("opção desconhecida: {a}"),
        }
    }
    if let Some(l) = lvl {
        s.level = Some(l);
        s.target = Target::Quality(vcompress::crf_for(l, s.codec));
    }
    s
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    match a.get(1).map(String::as_str) {
        Some("est") => {
            let s = parse(&a[3..]);
            let b = vcompress::estimate(Path::new(&a[2]), &s, |_| true).unwrap_or_else(|e| panic!("{e}")).unwrap();
            println!("{{\"estimate\":{b},\"secs\":{:.2}}}", t.elapsed().as_secs_f64());
        }
        Some("run") => {
            let s = parse(&a[4..]);
            match vcompress::run(Path::new(&a[2]), Path::new(&a[3]), &s, true, |_, _| true) {
                Ok(vcompress::Outcome::Done(d)) => println!(
                    "{{\"bytes\":{},\"in\":{},\"w\":{},\"h\":{},\"acopy\":{},\"aenc\":{},\"secs\":{:.2}}}",
                    d.bytes,
                    d.in_bytes,
                    d.width,
                    d.height,
                    d.audio_copied,
                    d.audio_encoded,
                    t.elapsed().as_secs_f64()
                ),
                Ok(vcompress::Outcome::Cancelled) => println!("cancelado"),
                Err(e) => {
                    eprintln!("erro: {e}");
                    std::process::exit(1)
                }
            }
        }
        Some("ext") => println!("{}", vcompress::output_ext(Path::new(&a[2])).unwrap()),
        _ => eprintln!("uso: vcompress est|run|ext ..."),
    }
}
