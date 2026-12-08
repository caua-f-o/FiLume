//! Testes do comparador com PDFs gerados na hora (precisa do PDFium:
//! defina FILUME_PDFIUM; sem ele os testes são pulados).

use filume_core::compare::{self as cmp, Category, Kind};
use std::path::{Path, PathBuf};

/// Gera um PDF mínimo: cada página é um conteúdo (operadores PDF) com a
/// fonte Helvetica disponível como /F1.
fn make_pdf(path: &Path, pages: &[String]) {
    let mut objs: Vec<String> = Vec::new();
    let n = pages.len();
    // 1 catálogo, 2 páginas, 3 fonte, depois (página, conteúdo) por página
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
    for (i, c) in pages.iter().enumerate() {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>", 5 + 2 * i));
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len() + 1));
    }
    let mut out = String::from("%PDF-1.4\n");
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1));
    for o in offs {
        out.push_str(&format!("{o:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1));
    std::fs::write(path, out).unwrap();
}

fn text_page(lines: &[&str], extra: &str) -> String {
    let mut s = String::from("BT /F1 14 Tf 72 700 Td 18 TL\n");
    for l in lines {
        s.push_str(&format!("({l}) Tj T*\n"));
    }
    s.push_str("ET\n");
    s.push_str(extra);
    s
}

const BODY: [&str; 4] = [
    "The quarterly report shows revenue growth across all regions",
    "Operating costs were reduced by careful supplier negotiation",
    "The board approved the new budget for the coming fiscal year",
    "Payment is due within thirty days of the invoice date",
];

fn dir() -> Option<PathBuf> {
    std::env::var_os("FILUME_PDFIUM")?;
    filume_core::pdf_init().ok()?;
    let d = std::env::temp_dir().join(format!("filume-cmp-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn run(a: &Path, b: &Path) -> cmp::Report {
    let i = |p| cmp::Input { path: p, password: None };
    cmp::run(i(a), i(b), &cmp::Options::default(), &mut |_, _| true).unwrap()
}

#[test]
fn compare_scenarios() {
    let Some(d) = dir() else {
        eprintln!("FILUME_PDFIUM não definido: teste pulado");
        return;
    };
    let base: Vec<String> = (0..3).map(|k| text_page(&BODY, &format!("0 0 1 rg 72 {} 200 40 re f\n", 300 + k * 10))).collect();
    let a = d.join("a.pdf");
    make_pdf(&a, &base);

    // 1) idênticos
    let same = d.join("same.pdf");
    make_pdf(&same, &base);
    let r = run(&a, &same);
    assert!(r.changes.is_empty(), "idênticos: {:?}", r.changes);
    assert_eq!(r.pairs.len(), 3);

    // 2) palavra trocada na página 2
    let mut v = base.clone();
    v[1] = v[1].replace("thirty days", "sixty days");
    let b = d.join("word.pdf");
    make_pdf(&b, &v);
    let r = run(&a, &b);
    assert_eq!(r.changes.len(), 1, "{:?}", r.changes);
    let c = &r.changes[0];
    assert_eq!(c.kind, Kind::Replaced);
    assert_eq!((c.page_a, c.page_b), (Some(1), Some(1)));
    assert_eq!((c.text_a.as_str(), c.text_b.as_str()), ("thirty", "sixty"));
    assert!(!c.rects_a.is_empty() && !c.rects_b.is_empty());

    // 3) página inserida no começo: o resto continua alinhado
    let mut v = base.clone();
    v.insert(0, text_page(&["A brand new cover page", "with a completely different subject"], ""));
    let b = d.join("ins.pdf");
    make_pdf(&b, &v);
    let r = run(&a, &b);
    assert_eq!(r.changes.len(), 1, "{:?}", r.changes);
    assert_eq!(r.changes[0].kind, Kind::PageInserted);
    assert_eq!(r.changes[0].page_b, Some(0));

    // 4) cor de um retângulo (só visual)
    let mut v = base.clone();
    v[2] = v[2].replace("0 0 1 rg", "1 0 0 rg");
    let b = d.join("color.pdf");
    make_pdf(&b, &v);
    let r = run(&a, &b);
    assert!(!r.changes.is_empty(), "cor não detectada");
    assert!(r.changes.iter().all(|c| c.page_a == Some(2) && matches!(c.kind.category(), Category::Color | Category::Graphic)), "{:?}", r.changes);

    // 5) negrito/tamanho: formatação
    let mut v = base.clone();
    v[0] = v[0].replacen("/F1 14 Tf", "/F1 18 Tf", 1);
    let b = d.join("fmt.pdf");
    make_pdf(&b, &v);
    let r = run(&a, &b);
    assert!(r.changes.iter().any(|c| c.kind == Kind::Format && c.detail.contains("14") && c.detail.contains("18")), "{:?}", r.changes);
    assert!(r.changes.iter().all(|c| c.kind.category() != Category::Text), "{:?}", r.changes);

    let _ = std::fs::remove_dir_all(&d);
}
