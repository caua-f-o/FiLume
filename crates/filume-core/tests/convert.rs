//! FiConverter de ponta a ponta, pelo trabalhador isolado (o exemplo
//! convert_cli faz o papel do app). Precisa do ffmpeg na linha de comando,
//! do motor (FILUME_FFMPEG) e de `cargo build --example convert_cli`;
//! sem eles o teste é pulado.
use filume_core::convert::{self, media, Family, Options, Runner};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn setup(tag: &str) -> Option<(Runner, PathBuf)> {
    if media::engine().is_err() {
        eprintln!("motor de vídeo ausente: teste pulado");
        return None;
    }
    let exe = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/convert_cli");
    if !exe.exists() {
        eprintln!("rode `cargo build --example convert_cli`: teste pulado");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("filume-conv-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Some((Runner { exe }, dir))
}

fn ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).status().map(|s| s.success()).unwrap_or(false)
}

#[test]
fn every_audio_target_and_cancel() {
    let Some((runner, dir)) = setup("a") else { return };
    let src = dir.join("fonte.mp4");
    let ok = ffmpeg(&[
        "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30", "-f", "lavfi", "-i", "sine=f=440:r=48000", "-t", "4",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", src.to_str().unwrap(),
    ]);
    if !ok {
        eprintln!("ffmpeg ausente: teste pulado");
        return;
    }
    let p = convert::probe(&runner, &src).unwrap();
    assert!(p.has_video && p.has_audio && p.width == 640);
    let never = AtomicBool::new(false);
    let out = dir.join("saida");
    for t in ["mp3", "m4a", "ogg", "opus", "flac", "alac", "wav", "aiff", "wma", "mkv", "mov", "avi", "gif"] {
        let mut last = 0.0;
        let d = convert::convert(&runner, &[src.clone()], Family::Video, t, &Options::default(), &out, "fonte", &never, &mut |f| last = f)
            .unwrap_or_else(|e| panic!("{t}: {e}"))
            .unwrap();
        assert_eq!(d.files.len(), 1, "{t}");
        assert!(d.check.starts_with("Conferido"), "{t}: {}", d.check);
        assert!(last > 0.9, "{t}: progresso parou em {last}");
        if t != "gif" {
            let q = convert::probe(&runner, &d.files[0]).unwrap();
            assert!((q.duration_us - 4_000_000).abs() < 300_000, "{t}: duração {}", q.duration_us);
        }
    }
    // nada sobrescrito: segunda conversão ganha "(2)"
    let d = convert::convert(&runner, &[src.clone()], Family::Video, "mp3", &Options::default(), &out, "fonte", &never, &mut |_| {}).unwrap().unwrap();
    assert!(d.files[0].ends_with("fonte (2).mp3"));

    // cancelar: um vídeo maior recodificado, cancelado no meio
    let big = dir.join("grande.mp4");
    assert!(ffmpeg(&[
        "-f", "lavfi", "-i", "mandelbrot=s=1280x720:r=30", "-t", "20", "-c:v", "libx264", "-preset", "ultrafast", big.to_str().unwrap()
    ]));
    let cancel = AtomicBool::new(false);
    let t0 = Instant::now();
    let opts = Options { max_side: 480, ..Default::default() };
    let r = convert::convert(&runner, &[big], Family::Video, "mp4", &opts, &out, "grande", &cancel, &mut |f| {
        if f > 0.05 {
            cancel.store(true, Ordering::SeqCst)
        }
    })
    .unwrap();
    assert!(r.is_none(), "deveria ter cancelado");
    assert!(t0.elapsed() < Duration::from_secs(30));
    assert!(!out.join("grande.mp4").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn refuses_and_reports_damage() {
    let Some((runner, dir)) = setup("b") else { return };
    let exe = dir.join("foto.png");
    std::fs::write(&exe, b"MZ\x90\x00\x03\x00\x00\x00\x04\x00").unwrap();
    assert!(convert::inspect(&exe).is_err());
    let junk = dir.join("musica.mp3");
    std::fs::write(&junk, vec![0x5au8; 20_000]).unwrap();
    let never = AtomicBool::new(false);
    let e = convert::convert(&runner, &[junk], Family::Audio, "wav", &Options::default(), &dir.join("o"), "musica", &never, &mut |_| {}).unwrap_err();
    assert!(e.contains("danificado") || e.contains("abrir"), "{e}");
    assert!(!dir.join("o").join("musica.wav").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn documents_sheets_and_archives() {
    let Some((runner, dir)) = setup("d") else { return };
    let never = AtomicBool::new(false);
    let out = dir.join("saida");
    let md = dir.join("nota.md");
    std::fs::write(&md, "# Título\n\nTexto **forte** com [link](https://exemplo.com).\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n").unwrap();
    let info = convert::inspect(&md).unwrap();
    assert_eq!(info.family, Family::Text);
    for t in ["pdf", "docx", "html", "rtf", "txt"] {
        let d = convert::convert(&runner, &[md.clone()], Family::Text, t, &Options::default(), &out, "nota", &never, &mut |_| {})
            .unwrap_or_else(|e| panic!("{t}: {e}"))
            .unwrap();
        assert!(d.check.starts_with("Conferido"), "{t}: {}", d.check);
    }
    // o PDF gerado volta para Word com título, tabela e link editáveis
    let pdf = out.join("nota.pdf");
    assert_eq!(convert::inspect(&pdf).unwrap().family, Family::Pdf);
    let d = convert::convert(&runner, &[pdf], Family::Pdf, "docx", &Options::default(), &out, "de-pdf", &never, &mut |_| {})
        .unwrap_or_else(|e| panic!("pdf→docx: {e}"))
        .unwrap();
    assert!(d.check.starts_with("Conferido") && d.check.contains("1 tabela"), "{}", d.check);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&d.files[0]).unwrap()).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut z.by_name("word/document.xml").unwrap(), &mut xml).unwrap();
    for want in ["Título", "forte", "<w:tbl>", "<w:hyperlink", "<w:b/>"] {
        assert!(xml.contains(want), "falta {want} no DOCX");
    }
    let csv = dir.join("tabela.csv");
    std::fs::write(&csv, "Nome;Valor;Data\nAna;1.234,5;31/01/2024\nBia;2;01/02/2024\n").unwrap();
    assert_eq!(convert::inspect(&csv).unwrap().family, Family::Spreadsheet);
    for t in ["xlsx", "ods", "csv", "pdf", "html", "md"] {
        let d = convert::convert(&runner, &[csv.clone()], Family::Spreadsheet, t, &Options::default(), &out, "tabela", &never, &mut |_| {})
            .unwrap_or_else(|e| panic!("{t}: {e}"))
            .unwrap();
        assert!(d.check.starts_with("Conferido"), "{t}: {}", d.check);
    }
    // o XLSX gerado vira de novo ODS e CSV
    let xlsx = out.join("tabela.xlsx");
    let d = convert::convert(&runner, &[xlsx], Family::Spreadsheet, "ods", &Options::default(), &out, "de-xlsx", &never, &mut |_| {}).unwrap().unwrap();
    assert!(d.check.contains("9 célula"), "{}", d.check);
    // texto não é compactado: a rota de compactados recusa
    assert!(convert::convert(&runner, &[md.clone()], Family::Archive, "7z", &Options::default(), &out, "x", &never, &mut |_| {}).is_err());
    let src = dir.join("pacote.tar.gz");
    let ok = Command::new("tar").args(["czf", src.to_str().unwrap(), "-C", dir.to_str().unwrap(), "nota.md", "tabela.csv"]).status().map(|s| s.success()).unwrap_or(false);
    if ok {
        assert_eq!(convert::inspect(&src).unwrap().family, Family::Archive);
        for t in ["zip", "7z", "txz"] {
            let d = convert::convert(&runner, &[src.clone()], Family::Archive, t, &Options::default(), &out, "pacote.tar", &never, &mut |_| {})
                .unwrap_or_else(|e| panic!("{t}: {e}"))
                .unwrap();
            assert!(d.check.contains("2 arquivo"), "{t}: {}", d.check);
            let name = d.files[0].file_name().unwrap().to_string_lossy().into_owned();
            assert!(name == format!("pacote.{}", if t == "txz" { "tar.xz" } else { t }), "{t}: {name}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Documentos e apresentações pelo motor de Office (LibreOffice). Precisa de
/// FILUME_OFFICE apontando para o `soffice`; sem ele o teste é pulado.
#[test]
fn office_documents_and_slides() {
    if !convert::office::available() {
        eprintln!("motor de Office ausente (FILUME_OFFICE): teste pulado");
        return;
    }
    let Some((runner, dir)) = setup("o") else { return };
    let never = AtomicBool::new(false);
    let out = dir.join("saida");
    // um DOCX feito pelo próprio FiConverter (Markdown → Word)
    let md = dir.join("relatorio.md");
    std::fs::write(&md, "# Relatório de vendas\n\nTexto **forte** e *itálico* com acentuação: ação, coração.\n\n- item um\n- item dois\n\n| Mês | Valor |\n|---|---|\n| Jan | 10 |\n").unwrap();
    let d = convert::convert(&runner, &[md], Family::Text, "docx", &Options::default(), &dir, "relatorio", &never, &mut |_| {}).unwrap().unwrap();
    let docx = d.files[0].clone();
    assert_eq!(convert::inspect(&docx).unwrap().family, Family::Document);
    for t in ["pdf", "odt", "docx", "rtf", "html", "md", "txt"] {
        let mut last = 0.0;
        let r = convert::convert(&runner, &[docx.clone()], Family::Document, t, &Options::default(), &out, "relatorio", &never, &mut |f| last = f)
            .unwrap_or_else(|e| panic!("docx→{t}: {e}"))
            .unwrap();
        assert!(r.check.starts_with("Conferido"), "{t}: {}", r.check);
        assert!(last > 0.5, "{t}: progresso {last}");
        let f = &r.files[0];
        assert!(f.extension().unwrap() == t, "{t}: {}", f.display());
        if matches!(t, "html" | "md" | "txt") {
            let s = std::fs::read_to_string(f).unwrap();
            assert!(s.contains("Relatório de vendas") && s.contains("coração"), "{t}: {s}");
        }
    }
    // o PDF tem o texto
    let pdf = out.join("relatorio.pdf");
    let doc = filume_core::PdfDoc::open(&pdf, None).unwrap();
    assert!(doc.page_count() >= 1);

    // apresentação: ODP simples → PPTX pelo soffice, depois as rotas
    let fodp = dir.join("slides.fodp");
    std::fs::write(&fodp, r#"<?xml version="1.0" encoding="UTF-8"?><office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.presentation"><office:body><office:presentation><draw:page draw:name="um"><draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="3cm"><draw:text-box><text:p>Primeiro slide</text:p></draw:text-box></draw:frame></draw:page><draw:page draw:name="dois"><draw:frame svg:x="2cm" svg:y="2cm" svg:width="20cm" svg:height="3cm"><draw:text-box><text:p>Segundo slide</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document>"#).unwrap();
    let soffice = convert::office::soffice().unwrap();
    let prof = format!("-env:UserInstallation=file://{}", dir.join("perfil-teste").display());
    let ok = Command::new(&soffice).args(["--headless", "--norestore", &prof, "--convert-to", "pptx", "--outdir"]).arg(&dir).arg(&fodp).status().map(|s| s.success()).unwrap_or(false);
    assert!(ok);
    let pptx = dir.join("slides.pptx");
    assert_eq!(convert::inspect(&pptx).unwrap().family, Family::Presentation);
    for t in ["pdf", "odp", "pptx", "png", "jpg"] {
        let r = convert::convert(&runner, &[pptx.clone()], Family::Presentation, t, &Options::default(), &out, "slides", &never, &mut |_| {})
            .unwrap_or_else(|e| panic!("pptx→{t}: {e}"))
            .unwrap();
        assert!(r.check.starts_with("Conferido"), "{t}: {}", r.check);
        if matches!(t, "png" | "jpg") {
            assert_eq!(r.files.len(), 2, "{t}: uma imagem por slide");
        }
    }
    // documento danificado: erro claro, nada entregue
    let bad = dir.join("quebrado.docx");
    std::fs::write(&bad, b"PK\x03\x04word/ lixo lixo lixo").unwrap();
    let e = convert::convert(&runner, &[bad], Family::Document, "pdf", &Options::default(), &out, "quebrado", &never, &mut |_| {}).unwrap_err();
    assert!(e.contains("LibreOffice") || e.contains("danificado"), "{e}");
    assert!(!out.join("quebrado.pdf").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ebooks_round_trip() {
    let Some((runner, dir)) = setup("e") else { return };
    let never = AtomicBool::new(false);
    let out = dir.join("saida");
    let md = dir.join("livro.md");
    std::fs::write(&md, "# Capítulo um\n\nTexto **forte** com acentuação: ação, coração.\n\n## Seção\n\n- item um\n- item dois\n\n# Capítulo dois\n\nFim do livro com [link](https://example.com).\n").unwrap();
    let e = convert::convert(&runner, &[md], Family::Text, "epub", &Options::default(), &dir, "livro", &never, &mut |_| {}).unwrap().unwrap();
    assert!(e.check.contains("2 capítulo(s)"), "{}", e.check);
    let epub = e.files[0].clone();
    assert_eq!(convert::inspect(&epub).unwrap().family, Family::Ebook);
    for t in ["mobi", "epub", "html", "md", "txt", "pdf", "docx"] {
        let mut last = 0.0;
        let r = convert::convert(&runner, &[epub.clone()], Family::Ebook, t, &Options::default(), &out, "livro", &never, &mut |f| last = f)
            .unwrap_or_else(|e| panic!("epub→{t}: {e}"))
            .unwrap();
        assert!(r.check.starts_with("Conferido"), "{t}: {}", r.check);
        assert!(last > 0.5, "{t}: progresso {last}");
        if matches!(t, "html" | "md" | "txt") {
            let s = std::fs::read_to_string(&r.files[0]).unwrap();
            assert!(s.contains("Capítulo dois") && s.contains("coração"), "{t}: {s}");
        }
    }
    // MOBI de volta para EPUB, sem perder capítulos
    let mobi = out.join("livro.mobi");
    assert_eq!(convert::inspect(&mobi).unwrap().family, Family::Ebook);
    let back = convert::convert(&runner, &[mobi], Family::Ebook, "epub", &Options::default(), &dir.join("volta"), "livro", &never, &mut |_| {}).unwrap().unwrap();
    assert!(back.check.contains("2 capítulo(s)"), "{}", back.check);
    // livro danificado: erro claro e nada gravado
    let bad = dir.join("quebrado.epub");
    let mut data = std::fs::read(&epub).unwrap();
    data.truncate(data.len() / 3);
    std::fs::write(&bad, &data).unwrap();
    let r = convert::convert(&runner, &[bad], Family::Ebook, "mobi", &Options::default(), &dir.join("ruim"), "quebrado", &never, &mut |_| {});
    assert!(r.is_err(), "livro danificado deveria falhar");
    assert!(!dir.join("ruim").join("quebrado.mobi").exists());
}
