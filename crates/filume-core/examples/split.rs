//! Divide um PDF pela linha de comando (mesma interface do executor de referência do PDFsam).
//! uso: split <entrada> <pasta> <prefixo> <modo> [arg] [--discard] [--plan] [--neutral|--uncompress]
//! modos: all | even | odd | after 2,5 | every N | bookmarks NIVEL [regex] | size BYTES
use filume_core::split::{self, Compression, Mode, Options};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let flags: Vec<&String> = a.iter().filter(|s| s.starts_with("--")).collect();
    let pos: Vec<&String> = a.iter().filter(|s| !s.starts_with("--")).collect();
    let mode = match pos[4].as_str() {
        "all" => Mode::EveryPage,
        "even" => Mode::Even,
        "odd" => Mode::Odd,
        "after" => Mode::After(split::parse_pages(pos[5]).unwrap()),
        "every" => Mode::EveryN(pos[5].parse().unwrap()),
        "bookmarks" => Mode::Bookmarks { level: pos[5].parse().unwrap(), regex: pos.get(6).map(|s| s.to_string()).unwrap_or_default() },
        "size" => Mode::Size(pos[5].parse().unwrap()),
        m => panic!("modo {m}"),
    };
    let o = Options {
        mode,
        name_pattern: pos[3].clone(),
        discard_bookmarks: flags.iter().any(|f| *f == "--discard"),
        overwrite: !flags.iter().any(|f| *f == "--no-overwrite"),
        compression: if flags.iter().any(|f| *f == "--neutral") {
            Compression::Neutral
        } else if flags.iter().any(|f| *f == "--uncompress") {
            Compression::Uncompress
        } else {
            Compression::Compress
        },
        ..Default::default()
    };
    let t = std::time::Instant::now();
    if flags.iter().any(|f| *f == "--plan") {
        for p in split::plan(Path::new(pos[1]), None, &o).unwrap() {
            println!("{}\t{}-{}", p.name, p.first, p.last);
        }
        return;
    }
    std::fs::create_dir_all(pos[2]).unwrap();
    match split::pdf(Path::new(pos[1]), None, Path::new(pos[2]), &o, |_, _| {}) {
        Ok((st, parts)) => {
            for p in &parts {
                println!("{}\t{}-{}\t{}", p.name, p.first, p.last, p.bytes);
            }
            println!("fipdf: {:.2}s, {} arquivos, {} marcadores, {} campos", t.elapsed().as_secs_f32(), st.files, st.bookmarks, st.fields);
        }
        Err(e) => {
            eprintln!("ERRO: {e}");
            std::process::exit(1);
        }
    }
}
