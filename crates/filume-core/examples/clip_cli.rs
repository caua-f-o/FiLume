//! clip_cli in.pdf pasta-saida
//!
//! Monta os pacotes de "Copiar" de cada objeto/imagem/parágrafo da primeira
//! página e grava cada formato num arquivo (o que iria para a área de
//! transferência), mais os "Salvar como" de cada tipo.
use filume_core::clip::{self, DrawingFormat, ImageSave, TextFormat};
use filume_core::edit::Session;
use filume_core::extract;
use filume_core::PdfDoc;
use std::path::Path;

fn dump(out: &Path, name: &str, c: &clip::Clip) {
    for f in c.formats() {
        let ext = match f {
            "text" => "txt",
            "rtf" => "rtf",
            "html" => "cfhtml",
            "png" => "png",
            "emf" => "emf",
            "svg" => "svg",
            "files" => "files",
            "Csv" => "csv",
            o => o,
        };
        let d = c.get(f).unwrap();
        std::fs::write(out.join(format!("{name}.clip.{ext}")), d).unwrap();
        if f == "png" {
            std::fs::write(out.join(format!("{name}.clip.dibv5")), clip::build("dibv5", d).unwrap()).unwrap();
        }
        if f == "files" {
            std::fs::write(out.join(format!("{name}.clip.hdrop")), clip::build("hdrop", d).unwrap()).unwrap();
        }
    }
    println!("{name}: {}", c.formats().join(", "));
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pdf = Path::new(&a[1]);
    let out = Path::new(&a[2]);
    std::fs::create_dir_all(out).unwrap();
    let doc = PdfDoc::open(pdf, None).expect("abrir");
    let ses = Session::open(pdf, None).expect("sessão");
    let page = 0;
    let all = extract::PATHS | extract::IMAGES | extract::TEXT;
    for o in ses.objects(page).unwrap_or_default() {
        let name = clip::file_stem(pdf, &format!("p1 objeto {}", o.id));
        match clip::drawing_clip(&doc, page, o.rect, all, &name) {
            Ok((c, notes)) => {
                dump(out, &format!("o{}", o.id), &c);
                for n in notes {
                    println!("  nota: {n}");
                }
            }
            Err(e) => println!("o{}: {e}", o.id),
        }
        for f in [DrawingFormat::Svg, DrawingFormat::Emf, DrawingFormat::Pdf, DrawingFormat::Png] {
            clip::save_drawing(&doc, page, o.rect, all, f, 150.0, &out.join(format!("o{}.save.{}", o.id, f.ext()))).unwrap();
        }
    }
    for im in doc.page_images(page).unwrap_or_default() {
        let name = clip::file_stem(pdf, &format!("p1 imagem {}", im.index));
        match clip::image_clip(&doc, page, im.index, &name) {
            Ok(c) => dump(out, &format!("img{}", im.index), &c),
            Err(e) => println!("img{}: {e}", im.index),
        }
        for (f, n) in [(ImageSave::Original, "orig"), (ImageSave::Png, "png"), (ImageSave::Jpeg, "jpg")] {
            let p = out.join(format!("img{}.save_{n}", im.index));
            let ext = clip::save_image(&doc, page, im.index, f, &p).unwrap();
            std::fs::rename(&p, p.with_extension(format!("save_{n}.{ext}"))).unwrap();
        }
    }
    if let Ok((info, blocks)) = ses.blocks(page) {
        let all: Vec<usize> = (0..blocks.len()).collect();
        let p = extract::pieces(&info, &blocks, &all);
        dump(out, "texto", &clip::text_clip(&info, &p));
        for f in [TextFormat::Txt, TextFormat::Rtf, TextFormat::Html, TextFormat::Md, TextFormat::Csv] {
            clip::save_text(&info, &p, f, &out.join(format!("texto.save.{}", f.ext()))).unwrap();
        }
        // primeira tabela sozinha
        if let Some(t) = blocks.iter().find_map(|b| b.cell.map(|c| c.table)) {
            let sel: Vec<usize> = (0..blocks.len()).filter(|&k| blocks[k].cell.is_some_and(|c| c.table == t)).collect();
            let p = extract::pieces(&info, &blocks, &sel);
            dump(out, "tabela", &clip::text_clip(&info, &p));
        }
    }
    println!("temp: {}", clip::temp_dir().display());
}
