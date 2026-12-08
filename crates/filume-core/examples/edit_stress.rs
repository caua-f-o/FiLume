//! Estresse do editor: edita o maior parágrafo editável (até a 3ª página),
//! salva com verificação e mede. Uso: `edit_stress <pdf> <pasta>`.
use filume_core::edit::Session;
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let a: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    filume_core::pdf_init().expect("pdfium");
    std::fs::create_dir_all(&a[1]).unwrap();
    let t0 = Instant::now();
    let mut s = match Session::open(&a[0], None) {
        Ok(s) => s,
        Err(e) => return println!("NAOABRE {e}"),
    };
    let n = s.page_count();
    let mut total_blocks = 0;
    let mut non_editable = 0;
    let mut pick = None;
    for p in 0..n.min(3) {
        let (info, blocks) = match s.blocks(p) {
            Ok(x) => x,
            Err(e) => return println!("ERRO blocos: {e}"),
        };
        if info.error {
            println!("CONTEUDO_INVALIDO pág {p}");
        }
        total_blocks += blocks.len();
        non_editable += blocks.iter().filter(|b| !b.editable).count();
        if pick.is_none() {
            if let Some(b) = blocks.iter().filter(|b| b.editable && b.text().split_whitespace().count() >= 3).max_by_key(|b| b.text().len()) {
                pick = Some((p, b.clone()));
            }
        }
    }
    let t_an = t0.elapsed();
    let Some((p, b)) = pick else {
        return println!("SEMTEXTO blocos={total_blocks} naoedit={non_editable} {:.0}ms", t_an.as_secs_f64() * 1e3);
    };
    let mut spec = b.spec();
    let text = b.text();
    let words: Vec<&str> = text.split_whitespace().collect();
    let w = words[words.len() / 2].to_string();
    spec.replace_first(&w, "EDITADO pelo FiLume");
    let t1 = Instant::now();
    if let Err(e) = s.apply(p, b.id, &spec, true) {
        return println!("ERRO aplicar: {e}");
    }
    let t_ap = t1.elapsed();
    let out = a[1].join("out.pdf");
    let t2 = Instant::now();
    match s.save_verified(&out, &mut |_| {}) {
        Ok(r) => println!(
            "OK pág={p} blocos={total_blocks} naoedit={non_editable} textos={} analisar={:.0}ms aplicar={:.0}ms salvar={:.0}ms",
            r.texts_checked,
            t_an.as_secs_f64() * 1e3,
            t_ap.as_secs_f64() * 1e3,
            t2.elapsed().as_secs_f64() * 1e3
        ),
        Err(e) => println!("VERIF {e}"),
    }
}
