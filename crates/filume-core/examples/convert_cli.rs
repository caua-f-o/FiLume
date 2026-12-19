//! Conversão pela linha de comando, com o mesmo trabalhador isolado do app.
//!   convert_cli <destino> <pasta de saída> <entrada> [entrada...] [--q 0|1|2] [--merge] [--kbps N] [--side N]
//!   convert_cli --probe <arquivo>
use filume_core::convert::{self, Options, Runner};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn main() {
    if convert::worker::is_worker() {
        convert::worker::worker_main();
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let runner = Runner::current().unwrap();
    if args.first().map(|s| s.as_str()) == Some("--probe") {
        match convert::probe(&runner, &PathBuf::from(&args[1])) {
            Ok(p) => println!("{}", serde_json::to_string_pretty(&p).unwrap()),
            Err(e) => {
                eprintln!("ERRO: {e}");
                std::process::exit(1)
            }
        }
        return;
    }
    let mut o = Options::default();
    let mut take = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        if i < args.len() && !args[i].starts_with("--") {
            Some(args.remove(i))
        } else {
            Some(String::new())
        }
    };
    if let Some(q) = take("--q") {
        o.quality = q.parse().unwrap();
    }
    if let Some(k) = take("--kbps") {
        o.audio_kbps = k.parse().unwrap();
    }
    if let Some(s) = take("--side") {
        o.max_side = s.parse().unwrap();
    }
    o.merge_pdf = take("--merge").is_some();
    o.strip_metadata = take("--strip").is_some();
    o.pdfa = take("--pdfa").is_some();
    let (target, out) = (args[0].clone(), PathBuf::from(&args[1]));
    let inputs: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
    let info = match convert::inspect(&inputs[0]) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("RECUSADO: {e}");
            std::process::exit(2)
        }
    };
    if let Some(w) = &info.warning {
        println!("aviso: {w}");
    }
    let stem = inputs[0].file_stem().unwrap().to_string_lossy().into_owned();
    let t = std::time::Instant::now();
    let never = AtomicBool::new(false);
    match convert::convert(&runner, &inputs, info.family, &target, &o, &out, &stem, &never, &mut |_| {}) {
        Ok(Some(d)) => {
            println!("família {:?} → {target} em {:.2}s (isolamento {:#x})", info.family, t.elapsed().as_secs_f64(), d.sandbox);
            for f in &d.files {
                println!("  {}  {} bytes", f.display(), std::fs::metadata(f).map(|m| m.len()).unwrap_or(0));
            }
            for n in &d.notes {
                println!("  nota: {n}");
            }
            println!("  conferido: {}", d.check);
        }
        Ok(None) => println!("cancelado"),
        Err(e) => {
            eprintln!("ERRO: {e}");
            std::process::exit(1)
        }
    }
}
