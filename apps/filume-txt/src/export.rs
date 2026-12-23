//! Exportar pelo FiTo: o `FiTo.exe` instalado trabalha escondido, isolado como
//! sempre (ver `filume_core::convert::worker`), e aqui só chega o resultado.

use filume_core::convert::{self, Family, Options, Runner};
use crate::{md, read};
use ropey::Rope;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// Onde está o FiTo, se estiver instalado.
pub fn converter() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FITXT_FITO") {
        return Some(p.into()); // testes
    }
    let a = filume_core::app("filume.convert").filter(|a| a.available)?;
    let exe = std::env::current_exe().ok()?;
    [a.exe.clone(), a.exe.trim_end_matches(".exe").to_string()].iter().map(|n| exe.with_file_name(n)).find(|p| p.is_file())
}

pub fn open_hub() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let hub = exe.with_file_name(if cfg!(windows) { "FiLume.exe" } else { "FiLume" });
    std::process::Command::new(&hub).spawn().map(|_| ()).map_err(|_| "A central do FiLume não está na mesma pasta que o FiTXT.".into())
}

pub struct Job {
    pub to: PathBuf,
    rx: Receiver<Result<Vec<String>, String>>,
}

impl Job {
    /// Exporta o texto como está na tela, salvo ou não.
    pub fn start(ctx: &egui::Context, exe: PathBuf, text: Rope, dir: Option<PathBuf>, target: &'static str, to: PathBuf) -> Job {
        let (tx, rx) = channel();
        let (dest, ctx) = (to.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run(exe, &text, dir.as_deref(), target, &dest));
            ctx.request_repaint();
        });
        Job { to, rx }
    }
    pub fn take(&self) -> Option<Result<Vec<String>, String>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("o conversor parou".into())),
        }
    }
}

/// Lado maior de uma imagem levada para o documento: dá para imprimir bem numa A4.
const SIDE: usize = 1800;

/// Põe as imagens do computador dentro do texto. O conversor trabalha isolado,
/// sem ver outros arquivos, então só entra o que `read::local` deixa. Elas são
/// regravadas, sem os dados de quem fotografou.
fn embed(text: &str, dir: Option<&Path>) -> String {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let mut seen: HashMap<String, Option<String>> = HashMap::new();
    let mut total = 0;
    let mut get = |src: &str| -> Option<String> {
        if !seen.contains_key(src) {
            let u = (total < 100 << 20).then(|| data_uri(&read::local(dir, src)?)).flatten();
            total += u.as_ref().map_or(0, String::len);
            seen.insert(src.into(), u);
        }
        seen[src].clone()
    };
    let mut swap: Vec<(std::ops::Range<usize>, String)> = vec![];
    let mut open: Option<(String, String)> = None;
    for (e, r) in Parser::new_ext(text, md::options()).into_offset_iter() {
        match e {
            Event::Start(Tag::Image { dest_url, .. }) => open = Some((dest_url.to_string(), String::new())),
            Event::End(TagEnd::Image) => {
                if let Some((src, alt)) = open.take() {
                    if let Some(u) = get(&src) {
                        swap.push((r, format!("![{}]({u})", alt.replace(['[', ']', '\\', '`', '<', '\n', '\r'], " "))));
                    }
                }
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some(o) = &mut open {
                    o.1 += &t;
                }
            }
            Event::Html(_) | Event::InlineHtml(_) => {
                for (at, len, src) in md::images_in(&text[r.clone()]) {
                    if let Some(u) = get(&src.0) {
                        let alt = src.1.replace(['"', '<', '>', '&', '\n', '\r'], " ");
                        swap.push((r.start + at..r.start + at + len, format!("<img src=\"{u}\" alt=\"{alt}\">")));
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = String::with_capacity(text.len() + total);
    let mut at = 0;
    for (r, s) in swap {
        if r.start >= at {
            out += &text[at..r.start];
            out += &s;
            at = r.end;
        }
    }
    out + &text[at..]
}

fn data_uri(p: &Path) -> Option<String> {
    use image::{codecs::jpeg::JpegEncoder, ExtendedColorType, ImageEncoder};
    let (i, _) = read::picture(p, SIDE)?;
    let [w, h] = i.size.map(|n| n as u32);
    let mut out = Vec::new();
    // foto continua JPEG; desenho e tela ficam sem perda
    let photo = p.extension().is_some_and(|e| ["jpg", "jpeg", "jfif"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    if photo {
        let rgb: Vec<u8> = i.pixels.iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
        JpegEncoder::new_with_quality(&mut out, 90).write_image(&rgb, w, h, ExtendedColorType::Rgb8).ok()?;
    } else {
        let rgba: Vec<u8> = i.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
        image::codecs::png::PngEncoder::new(&mut out).write_image(&rgba, w, h, ExtendedColorType::Rgba8).ok()?;
    }
    Some(format!("data:image/{};base64,{}", if photo { "jpeg" } else { "png" }, convert::ebook::base64_encode(&out)))
}

fn run(exe: PathBuf, text: &Rope, dir: Option<&Path>, target: &str, to: &Path) -> Result<Vec<String>, String> {
    let work = convert::new_workdir();
    let r = (|| {
        let (src, out) = (work.join("entrada"), work.join("saida"));
        for d in [&src, &out] {
            std::fs::create_dir_all(d).map_err(|e| format!("a pasta temporária não pôde ser criada ({e})"))?;
        }
        let stem = to.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "documento".into());
        let input = src.join(format!("{}.md", convert::sanitize_stem(&stem)));
        std::fs::write(&input, embed(&text.to_string(), dir)).map_err(|e| format!("a pasta temporária não pôde ser gravada ({e})"))?;
        let done = convert::convert(&Runner { exe }, &[input], Family::Text, target, &Options::default(), &out, &stem, &AtomicBool::new(false), &mut |_| {})?.ok_or("cancelado")?;
        let made = done.files.first().ok_or("o conversor não gerou o arquivo")?;
        // ao lado e depois a troca: o arquivo antigo nunca fica pela metade
        let name = to.file_name().ok_or("nome inválido")?.to_string_lossy();
        let near = to.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        let r = std::fs::copy(made, &near).and_then(|_| std::fs::rename(&near, to));
        r.map_err(|e| {
            let _ = std::fs::remove_file(&near);
            format!("{} não pôde ser gravado. Se ele estiver aberto em outro programa, feche e tente de novo ({e})", to.display())
        })?;
        Ok(done.notes)
    })();
    let _ = std::fs::remove_dir_all(&work);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_pictures_go_inside() {
        let d = std::env::temp_dir().join(format!("fitxt-embed-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([9, 8, 7, 100])).save(d.join("a b.png")).unwrap();
        image::RgbImage::from_pixel(4000, 100, image::Rgb([9, 8, 7])).save(d.join("f.jpg")).unwrap();
        std::fs::write(d.join("falsa.png"), "nada").unwrap();
        let s = "ação ![a *b*](<a b.png>) x ![r][1]\n\n<p><img width=3 src='f.jpg' alt='F'> fim</p>\n\n![n](nada.png) ![w](https://x.com/a.png) ![z](falsa.png) ![s](/etc/a.png)\n\n`![a](f.jpg)`\n\n[1]: f.jpg\n";
        let o = embed(s, Some(&d));
        let u: Vec<&str> = o.split("data:image/").skip(1).map(|x| &x[..11]).collect();
        assert_eq!(u, ["png;base64,", "jpeg;base64", "jpeg;base64"]);
        assert!(o.starts_with("ação ![a b](data:") && o.contains("\" alt=\"F\"> fim</p>\n\n![n](nada.png) ![w](https://x.com/a.png) ![z](falsa.png) ![s](/etc/a.png)\n\n`![a](f.jpg)`\n\n[1]: f.jpg\n"));
        let doc = convert::doc::from_markdown(&o, "t");
        let size: Vec<_> = doc.blocks.iter().filter_map(|b| if let convert::doc::Block::Image(p) = b { Some((p.w, p.h, p.jpeg)) } else { None }).collect();
        assert_eq!(size, [(3, 2, false), (1800, 45, true), (1800, 45, true)]);
        assert_eq!(embed(s, None), s, "sem pasta não há o que buscar");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
