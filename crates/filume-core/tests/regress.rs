//! Regressões encontradas no teste de estresse (precisa do PDFium: defina
//! FILUME_PDFIUM; sem ele os testes são pulados).

use filume_core::{compress, split, PdfDoc};
use std::path::Path;

fn write_pdf(path: &Path, objs: &[String]) {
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

fn stream(dict: &str, data: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn dir(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("FILUME_PDFIUM")?;
    filume_core::pdf_init().ok()?;
    let d = std::env::temp_dir().join(format!("filume-regress-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// Formulários aninhados (página → Fx1 → Fx2 → imagem): o compressor
/// guardava uma referência ao quadro atual que ficava inválida quando o
/// formulário interno empilhava outro quadro (travamento).
#[test]
fn compress_nested_forms() {
    let Some(d) = dir("nested") else { return };
    let img = stream("/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", "\u{0}\u{7f}\u{7f}\u{0}");
    let objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /Fx1 5 0 R >> >> /Contents 4 0 R >>".into(),
        stream("", "q 1 0 0 1 10 10 cm /Fx1 Do Q 0 0 m 1 1 l S"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Fx2 6 0 R >> >>", "q /Fx2 Do Q 0 0 m 2 2 l S q Q"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Fx3 8 0 R >> >>", "q /Fx3 Do Q 1 0 0 1 0 0 cm"),
        img,
        stream("/Type /XObject /Subtype /Form /BBox [0 0 200 200] /Resources << /XObject << /Im1 7 0 R >> >>", "q 100 0 0 100 0 0 cm /Im1 Do Q"),
    ];
    let a = d.join("nested.pdf");
    write_pdf(&a, &objs);
    let out = d.join("out.pdf");
    compress::pdf(&a, &out, None, &compress::preset(2), |_, _| {}).unwrap();
    assert_eq!(PdfDoc::open(&out, None).unwrap().page_count(), 1);
    let _ = std::fs::remove_dir_all(&d);
}

/// Árvore de páginas com referência a objeto inexistente: o qpdf lançava
/// exceção e nenhuma ferramenta abria o arquivo. A página ausente é ignorada.
#[test]
fn split_missing_page_ref() {
    let Some(d) = dir("missing") else { return };
    let objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 99 0 R 4 0 R] /Count 3 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] >>".into(),
    ];
    let a = d.join("missing.pdf");
    write_pdf(&a, &objs);
    let o = split::Options { overwrite: true, ..Default::default() };
    let (_, parts) = split::pdf(&a, None, &d, &o, |_, _| {}).unwrap();
    assert_eq!(parts.len(), 2);
    let _ = std::fs::remove_dir_all(&d);
}

/// Editor de texto: troca uma palavra num PDF com Helvetica não embutida,
/// confere desfazer/refazer e que o texto antigo sumiu do arquivo salvo.
#[test]
fn edit_roundtrip_undo_redo() {
    use filume_core::edit::Session;
    let Some(d) = dir("edit") else { return };
    let content = "BT /F1 12 Tf 72 700 Td (Primeira linha do contrato original.) Tj 0 -16 Td (Segunda linha continua aqui.) Tj ET \
                   BT /F1 12 Tf 72 600 Td (Outro paragrafo separado.) Tj ET";
    let objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".into(),
        stream("", content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let a = d.join("edit.pdf");
    write_pdf(&a, &objs);
    let mut s = Session::open(&a, None).unwrap();
    let (_, blocks) = s.blocks(0).unwrap();
    let b = blocks.iter().find(|b| b.text().contains("original")).expect("bloco");
    assert!(b.editable);
    let mut sp = b.spec();
    assert!(sp.replace_first("original", "revisado"));
    s.apply(0, b.id, &sp, true).unwrap();
    assert_eq!(s.history(), (1, 0));
    let has = |s: &Session, w: &str| s.blocks(0).unwrap().1.iter().any(|b| b.text().contains(w));
    assert!(has(&s, "revisado") && !has(&s, "original"));
    assert_eq!(s.undo(), Some(0));
    assert!(has(&s, "original") && !has(&s, "revisado"));
    assert_eq!(s.redo(), Some(0));
    assert!(has(&s, "revisado"));
    let out = d.join("out.pdf");
    let rep = s.save_verified(&out, &mut |_| {}).unwrap();
    assert!(rep.texts_checked >= 1);
    let text: String = PdfDoc::open(&out, None).unwrap().page_text(0).unwrap().iter().map(|c| c.ch).collect();
    assert!(text.contains("revisado") && !text.contains("original"), "{text}");
    assert!(text.contains("Outro paragrafo separado"));
    let _ = std::fs::remove_dir_all(&d);
}
