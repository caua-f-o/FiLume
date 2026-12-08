//! extract_cli in.pdf pasta-saida [dpi]
//!
//! Exporta, de cada página, os elementos que a ferramenta Extrair oferece, para
//! conferência automática (tools/test_extract.js):
//!   p<N>_o<id>.{svg,emf,png}       objeto do editor (imagem, desenho, grupo)
//!   p<N>_area.{svg,emf,png,txt}    página inteira como área (tudo, recortado)
//!   p<N>_img<k>.{jpg|png}           imagem original
//!   p<N>_b<id>.{txt,rtf,html,md}    parágrafos; p<N>_t<k>.{tsv,csv,rtf,html} tabelas
//!   manifest.tsv                    uma linha por arquivo exportado
use filume_core::edit::Session;
use filume_core::extract::{self, Piece};
use filume_core::{ImageFormat, PdfDoc};
use std::fmt::Write as _;
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pdf = Path::new(&a[1]);
    let out = Path::new(&a[2]);
    let dpi: f64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(144.0);
    std::fs::create_dir_all(out).unwrap();
    let doc = PdfDoc::open(pdf, None).expect("abrir");
    let ses = Session::open(pdf, None).expect("sessão");
    let mut man = String::new();
    for page in 0..doc.page_count() {
        let (w, h) = doc.page_size(page).unwrap();
        let emit = |name: &str, kind: &str, rect: [f32; 4], flags: i32, man: &mut String| {
            let t0 = std::time::Instant::now();
            let sc = match doc.scene(page, rect, flags) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("{name}: {e}");
                    return;
                }
            };
            let svg = sc.svg();
            let emf = sc.emf();
            let ms = t0.elapsed().as_millis();
            std::fs::write(out.join(format!("{name}.svg")), &svg).unwrap();
            std::fs::write(out.join(format!("{name}.emf")), &emf).unwrap();
            std::fs::write(out.join(format!("{name}.txt")), sc.text()).unwrap();
            if let Ok(pdf) = doc.extract_pdf(page, rect, flags) {
                std::fs::write(out.join(format!("{name}.pdf")), pdf).unwrap();
            }
            let img = doc.render_region(page, rect, dpi, false, false).expect("região");
            img.save(&out.join(format!("{name}.png")), ImageFormat::Png, 0).unwrap();
            let (n, why) = sc.unsupported();
            let _ = writeln!(
                man,
                "{name}\t{kind}\t{page}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\t{}\t{}\t{}\t{}\t{n}\t{}\t{}\t{}\t{ms}",
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                img.width(),
                img.height(),
                sc.paths(),
                sc.texts(),
                why.join("; "),
                svg.len(),
                emf.len()
            );
        };
        // texto da página pela pdfium (referência do texto da área)
        if let Ok(t) = doc.page_text(page) {
            std::fs::write(out.join(format!("p{page}_pagina.txt")), t.iter().map(|c| c.ch).collect::<String>()).unwrap();
        }
        // página inteira
        emit(&format!("p{page}_area"), "area", [0.0, 0.0, 1.0, 1.0], extract::PATHS | extract::IMAGES | extract::TEXT | extract::AREA, &mut man);
        // objetos do editor
        if let Ok(objs) = ses.objects(page) {
            for o in &objs {
                let flags = match o.kind.as_str() {
                    "imagem" => extract::IMAGES,
                    "grupo" => extract::PATHS | extract::IMAGES | extract::TEXT,
                    _ => extract::PATHS | extract::IMAGES | extract::TEXT,
                };
                // área = caixa do objeto, com tudo dentro (comparável com a renderização da região)
                emit(&format!("p{page}_o{}", o.id), &o.kind, o.rect, flags, &mut man);
            }
        }
        // imagens originais
        if let Ok(imgs) = doc.page_images(page) {
            for im in &imgs {
                if let Ok((bytes, jpeg)) = doc.image_file(page, im.index) {
                    let name = format!("p{page}_img{}.{}", im.index, if jpeg { "jpg" } else { "png" });
                    std::fs::write(out.join(&name), &bytes).unwrap();
                    let _ = writeln!(
                        man,
                        "{name}\timagem-arquivo\t{page}\t{:.5}\t{:.5}\t{:.5}\t{:.5}\t{}\t{}\t{}\t{:x}",
                        im.rect[0], im.rect[1], im.rect[2], im.rect[3], im.pixel_w, im.pixel_h, jpeg, im.hash
                    );
                }
            }
        }
        // parágrafos e tabelas
        if let Ok((info, blocks)) = ses.blocks(page) {
            let mut tables_done = Vec::new();
            for (i, b) in blocks.iter().enumerate() {
                if let Some(c) = b.cell {
                    if tables_done.contains(&c.table) {
                        continue;
                    }
                    tables_done.push(c.table);
                    let sel: Vec<usize> = blocks.iter().enumerate().filter(|(_, x)| x.cell.is_some_and(|y| y.table == c.table)).map(|(k, _)| k).collect();
                    let p = extract::pieces(&info, &blocks, &sel);
                    if let Some(Piece::Table(t)) = p.first() {
                        let base = format!("p{page}_t{}", c.table);
                        std::fs::write(out.join(format!("{base}.tsv")), extract::tsv(&t.grid())).unwrap();
                        std::fs::write(out.join(format!("{base}.csv")), extract::csv(&t.grid(), ';')).unwrap();
                        std::fs::write(out.join(format!("{base}.rtf")), extract::to_rtf(&info, &p)).unwrap();
                        std::fs::write(out.join(format!("{base}.html")), extract::html_document("t", &extract::to_html(&info, &p))).unwrap();
                        let _ = writeln!(man, "{base}\ttabela\t{page}\t{}\t{}", t.rows.len(), t.rows.first().map_or(0, |r| r.len()));
                    }
                    continue;
                }
                let p = extract::pieces(&info, &blocks, &[i]);
                let base = format!("p{page}_b{i}");
                std::fs::write(out.join(format!("{base}.txt")), extract::to_text(&p)).unwrap();
                std::fs::write(out.join(format!("{base}.rtf")), extract::to_rtf(&info, &p)).unwrap();
                std::fs::write(out.join(format!("{base}.html")), extract::html_document("b", &extract::to_html(&info, &p))).unwrap();
                std::fs::write(out.join(format!("{base}.md")), extract::to_markdown(&info, &p)).unwrap();
                let _ = writeln!(man, "{base}\tparagrafo\t{page}\t{:.5}\t{:.5}\t{:.5}\t{:.5}", b.rect[0], b.rect[1], b.rect[2], b.rect[3]);
            }
            // a página inteira como um documento só (Word recebe texto e tabelas intercalados)
            let all: Vec<usize> = (0..blocks.len()).collect();
            let p = extract::pieces(&info, &blocks, &all);
            std::fs::write(out.join(format!("p{page}_tudo.rtf")), extract::to_rtf(&info, &p)).unwrap();
            std::fs::write(out.join(format!("p{page}_tudo.html")), extract::html_document("p", &extract::to_html(&info, &p))).unwrap();
            std::fs::write(out.join(format!("p{page}_tudo.md")), extract::to_markdown(&info, &p)).unwrap();
        }
        let _ = (w, h);
    }
    std::fs::write(out.join("manifest.tsv"), man).unwrap();
}
