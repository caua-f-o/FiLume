//! Teste manual: redact <entrada> <saída> [--rect p:x0,y0,x1,y1]… (pontos do PDF)
//!   [--nrect p:x0,y0,x1,y1]… (0..1 da página exibida) [--find texto]… (tarja cada ocorrência)
//!   [--pattern solid|hatch|cross] [--fill RRGGBB] [--ink RRGGBB] [--border] [--label S]
//!   [--term S]… [--vectors] [--keep-meta] [--attach] [--annots] [--forms] [--bookmarks] [--pw S]
use filume_core::redact::*;
use filume_core::PdfDoc;
use std::path::Path;

fn hex(s: &str) -> [u8; 3] {
    let v = u32::from_str_radix(s, 16).unwrap();
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn rect(s: &str) -> (usize, [f32; 4]) {
    let (p, r) = s.split_once(':').unwrap();
    let v: Vec<f32> = r.split(',').map(|x| x.parse().unwrap()).collect();
    (p.parse().unwrap(), [v[0], v[1], v[2], v[3]])
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let all = |k: &str| -> Vec<String> { a.iter().enumerate().filter(|(_, x)| *x == k).map(|(i, _)| a[i + 1].clone()).collect() };
    let get = |k: &str| all(k).into_iter().next();
    let has = |k: &str| a.iter().any(|x| x == k);
    let pw = get("--pw");
    let input = Path::new(&a[0]);
    let mut o = Options::default();
    for r in all("--rect") {
        let (page, rect) = rect(&r);
        o.areas.push(Area { page, rect });
    }
    let finds = all("--find");
    if !all("--nrect").is_empty() || !finds.is_empty() {
        let doc = PdfDoc::open(input, pw.as_deref()).expect("abrir");
        for r in all("--nrect") {
            let (page, rect) = rect(&r);
            o.areas.push(Area { page, rect: doc.display_rect_to_page(page, rect).expect("coordenadas") });
        }
        for page in 0..doc.page_count() {
            let chars = doc.page_text(page).unwrap();
            let text: Vec<char> = chars.iter().map(|c| c.ch).collect();
            for f in &finds {
                let fc: Vec<char> = f.chars().collect();
                let mut i = 0;
                while i + fc.len() <= text.len() {
                    if text[i..i + fc.len()] == fc[..] {
                        let mut r = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
                        for c in &chars[i..i + fc.len()] {
                            if let Some(b) = c.rect {
                                r = [r[0].min(b[0]), r[1].min(b[1]), r[2].max(b[2]), r[3].max(b[3])];
                            }
                        }
                        if r[0] < r[2] {
                            let pr = doc.display_rect_to_page(page, r).unwrap();
                            o.areas.push(Area { page, rect: pr });
                        }
                        i += fc.len();
                    } else {
                        i += 1;
                    }
                }
            }
        }
    }
    o.pattern = match get("--pattern").as_deref() {
        Some("hatch") => Pattern::Hatch,
        Some("cross") => Pattern::Cross,
        _ => Pattern::Solid,
    };
    if let Some(c) = get("--fill") {
        o.fill = hex(&c);
    }
    if let Some(c) = get("--ink") {
        o.ink = hex(&c);
    }
    o.border = has("--border");
    o.label = get("--label").unwrap_or_default();
    o.terms = all("--term");
    o.remove_vectors = has("--vectors");
    o.remove_metadata = !has("--keep-meta");
    o.remove_attachments = has("--attach");
    o.remove_annotations = has("--annots");
    o.remove_forms = has("--forms");
    o.remove_bookmarks = has("--bookmarks");
    eprintln!("{} áreas", o.areas.len());
    match pdf(input, pw.as_deref(), Path::new(&a[1]), &o, |_| {}) {
        Ok(s) => println!("ok {s:?}"),
        Err(e) => println!("erro: {e}"),
    }
}
