//! Teste de estresse: roda todas as ferramentas do núcleo sobre um PDF e
//! confere o resultado. Uso: `stress <arquivo.pdf> <pasta-temporária>`.
//! Imprime uma linha "OK ..." ou "FALHA <ferramenta>: <motivo>" por problema.

use filume_core::{self as core, compare, compress, merge, protect, redact, split, PdfDoc, PdfWriter};
use std::path::{Path, PathBuf};

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (input, tmp) = (&args[0], &args[1]);
    std::fs::create_dir_all(tmp).unwrap();
    core::pdf_init().expect("pdfium");
    let mut fails: Vec<String> = Vec::new();
    let mut fail = |tool: &str, msg: String| fails.push(format!("{tool}: {msg}"));
    let in_size = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);

    let doc = match PdfDoc::open(input, None) {
        Ok(d) => d,
        Err(e) => {
            println!("NAOABRE {:?}", e.message);
            return;
        }
    };
    let n = doc.page_count();
    if n == 0 {
        println!("VAZIO");
        return;
    }
    // leitura: render + texto das 3 primeiras
    for i in 0..n.min(3) {
        if let Err(e) = doc.render(i, 400, 400) {
            fail("render", format!("pág {i}: {e}"));
        }
        let _ = doc.page_text(i);
        let _ = doc.page_rich_text(i);
        let _ = doc.page_objects(i);
    }
    let check = |p: &Path, want: Option<usize>| -> Result<usize, String> {
        let d = PdfDoc::open(p, None).map_err(|e| format!("não reabre: {}", e.message))?;
        let c = d.page_count();
        if let Some(w) = want {
            if c != w {
                return Err(format!("{c} páginas, esperado {w}"));
            }
        }
        if c > 0 {
            d.render(0, 200, 200).map_err(|e| format!("render: {e}"))?;
        }
        Ok(c)
    };
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let limit = in_size * 2 + 200_000;

    // salvar (bandeja): todas invertidas, uma girada, sem a primeira se n>1
    let out = tmp.join("save.pdf");
    let mut pages: Vec<(usize, i32)> = (0..n).rev().map(|i| (i, 0)).collect();
    if n > 1 {
        pages.pop();
    }
    pages[0].1 = 1;
    let want = pages.len();
    let r = (|| -> Result<(), String> {
        let mut w = PdfWriter::new()?;
        w.add_pages(&doc, &pages)?;
        w.save(&out)?;
        Ok(())
    })();
    match r.and_then(|_| check(&out, Some(want))) {
        Ok(_) if size(&out) > limit => fail("salvar", format!("cresceu {} -> {}", in_size, size(&out))),
        Ok(_) => {}
        Err(e) => fail("salvar", e),
    }

    // comprimir
    let out = tmp.join("comp.pdf");
    match compress::pdf(input, &out, None, &compress::preset(1), |_, _| {}).map_err(|e| e.to_string()).and_then(|_| check(&out, Some(n))) {
        Ok(_) if size(&out) > in_size + 50_000 => fail("comprimir", format!("cresceu {} -> {}", in_size, size(&out))),
        Ok(_) => {}
        Err(e) => fail("comprimir", e),
    }

    // mesclar consigo mesmo
    let out = tmp.join("merge.pdf");
    let inp = |pages| merge::Input { path: input.clone(), password: None, pages, title: None };
    let mo = merge::Options { bookmark_per_file: 1, keep_bookmarks: 1, keep_forms: 1, blank_after_odd: 0 };
    let sub = if n > 2 { Some(vec![2, 0]) } else { None };
    let want = n + sub.as_ref().map_or(n, |v| v.len());
    if let Err(e) = merge::pdf(&[inp(None), inp(sub)], &out, &mo, |_, _| {}).map_err(|e| e.to_string()).and_then(|_| check(&out, Some(want))) {
        fail("mesclar", e);
    }

    // dividir a cada página (no máximo 40 páginas para não demorar)
    if n <= 40 {
        let dir = tmp.join("split");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let so = split::Options { overwrite: true, ..Default::default() };
        match split::pdf(input, None, &dir, &so, |_, _| {}) {
            Ok((_, parts)) => {
                if parts.len() != n {
                    fail("dividir", format!("{} partes para {n} páginas", parts.len()));
                }
                for p in parts.iter().take(3) {
                    if let Err(e) = check(&dir.join(&p.name), Some(1)) {
                        fail("dividir", format!("{}: {e}", p.name));
                    }
                }
            }
            Err(e) => fail("dividir", e.to_string()),
        }
    }

    // proteger e remover a proteção
    let out = tmp.join("prot.pdf");
    let po = protect::Options { user_password: "abc123".into(), ..Default::default() };
    match protect::pdf(input, None, &out, &po, |_| {}) {
        Ok(()) => match PdfDoc::open(&out, Some("abc123")) {
            Ok(d) if d.page_count() == n => {
                if PdfDoc::open(&out, None).is_ok() {
                    fail("proteger", "abre sem senha".into());
                }
                let out2 = tmp.join("unprot.pdf");
                if let Err(e) = protect::remove(&out, Some("abc123"), &out2, |_| {}).map_err(|e| e.to_string()).and_then(|_| check(&out2, Some(n))) {
                    fail("remover proteção", e);
                }
            }
            Ok(d) => fail("proteger", format!("{} páginas", d.page_count())),
            Err(e) => fail("proteger", format!("não abre com senha: {}", e.message)),
        },
        Err(e) => fail("proteger", e.to_string()),
    }

    // tarjar o terço superior da primeira página
    if let Some((w, h)) = doc.page_size(0) {
        let out = tmp.join("redact.pdf");
        let ro = redact::Options { areas: vec![redact::Area { page: 0, rect: [0.0, (h * 0.66) as f32, w as f32, h as f32] }], ..Default::default() };
        if let Err(e) = redact::pdf(input, None, &out, &ro, |_| {}).map_err(|e| e.to_string()).and_then(|_| check(&out, Some(n))) {
            fail("tarjar", e);
        }
    }

    // comparar consigo mesmo (até 60 páginas)
    if n <= 60 {
        let i = || compare::Input { path: input, password: None };
        match compare::run(i(), i(), &compare::Options::default(), &mut |_, _| true) {
            Ok(r) if !r.changes.is_empty() => fail("comparar", format!("{} diferenças consigo mesmo", r.changes.len())),
            Ok(_) => {}
            Err(e) => fail("comparar", e.to_string()),
        }
    }

    if fails.is_empty() {
        println!("OK {n} pág");
    } else {
        for f in fails {
            println!("FALHA {f}");
        }
    }
}
