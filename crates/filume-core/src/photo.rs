//! Abertura "universal" de imagens (usada pelo FiIMG).
//!
//! Ordem de tentativas, da mais rápida e portátil para a mais dependente do
//! sistema:
//! 1. SVG/SVGZ: resvg (vetorial, desenhado no tamanho pedido);
//! 2. JPEG XL: jxl-oxide;
//! 3. RAW de câmera: a maior prévia JPEG embutida no arquivo;
//! 4. GIF, WebP e PNG animados: todos os quadros, com as durações;
//! 5. `image` (Rust puro): PNG, JPEG, GIF, WebP, TIFF, BMP, ICO/CUR, TGA,
//!    Netpbm, QOI, HDR, OpenEXR, DDS e farbfeld, já com a rotação EXIF;
//! 6. núcleo C++: stb (PSD), libheif (HEIC/HEIF, módulo engine-heif) e, no
//!    Windows, o WIC (JPEG XR, AVIF, RAW e outros codecs instalados);
//! 7. FFmpeg (módulo engine-ffmpeg), quando presente: HEIC e outros.
//!
//! Imagens maiores que `max_side` são reduzidas para a tela; as dimensões
//! originais continuam em [`Photo::width`]/[`Photo::height`].

use crate::Result;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, RgbaImage};
use std::io::Cursor;
use std::path::Path;

/// Um quadro RGBA (alfa não pré-multiplicado).
pub struct Frame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Duração do quadro em animações (0 em imagens paradas).
    pub delay_ms: u32,
}

pub struct Photo {
    /// Um quadro (imagem parada) ou vários (animação).
    pub frames: Vec<Frame>,
    /// Dimensões originais (antes de reduzir para a tela).
    pub width: u32,
    pub height: u32,
    /// Nome curto do formato ("JPEG", "SVG", "RAW"...).
    pub format: String,
    /// Observação sobre como foi aberta (ex.: prévia embutida de um RAW).
    pub note: Option<String>,
    /// Dados da câmera (EXIF), quando houver.
    pub exif: Option<Exif>,
    /// Algum pixel transparente (o visualizador mostra o xadrez por trás).
    pub has_alpha: bool,
}

/// O que interessa do EXIF para o painel de informações.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    pub make: String,
    pub model: String,
    pub lens: String,
    /// Data em que a foto foi tirada, como gravada ("2024:05:01 12:30:00").
    pub taken: String,
    /// Tempo de exposição em segundos.
    pub exposure: Option<f64>,
    pub f_number: Option<f64>,
    pub iso: Option<u32>,
    /// Distância focal em mm.
    pub focal: Option<f64>,
    pub orientation: Option<u8>,
    pub gps: bool,
}

impl Exif {
    pub fn is_empty(&self) -> bool {
        *self == Exif::default()
    }

    /// "Canon EOS R6" (sem repetir a marca quando o modelo já a traz).
    pub fn camera(&self) -> String {
        let (m, md) = (self.make.trim(), self.model.trim());
        if md.is_empty() {
            m.to_string()
        } else if m.is_empty() || md.to_lowercase().starts_with(&m.to_lowercase().split_whitespace().next().unwrap_or("").to_string()) {
            md.to_string()
        } else {
            format!("{m} {md}")
        }
    }

    /// "01/05/2024 12:30".
    pub fn taken_label(&self) -> String {
        let t = self.taken.trim();
        let (d, h) = t.split_once(' ').unwrap_or((t, ""));
        let p: Vec<&str> = d.split([':', '-']).collect();
        if p.len() == 3 && p[0].len() == 4 {
            let hm: String = h.chars().take(5).collect();
            format!("{}/{}/{} {}", p[2], p[1], p[0], hm).trim().to_string()
        } else {
            t.to_string()
        }
    }

    /// "1/125 s · f/2,8 · ISO 400 · 35 mm".
    pub fn exposure_label(&self) -> String {
        let mut v = Vec::new();
        if let Some(e) = self.exposure.filter(|e| *e > 0.0) {
            v.push(if e < 1.0 { format!("1/{:.0} s", 1.0 / e) } else { format!("{} s", trim_num(e)) });
        }
        if let Some(f) = self.f_number.filter(|f| *f > 0.0) {
            v.push(format!("f/{}", trim_num(f)));
        }
        if let Some(i) = self.iso.filter(|i| *i > 0) {
            v.push(format!("ISO {i}"));
        }
        if let Some(f) = self.focal.filter(|f| *f > 0.0) {
            v.push(format!("{} mm", trim_num(f)));
        }
        v.join(" · ")
    }
}

fn trim_num(v: f64) -> String {
    let s = format!("{v:.1}");
    s.trim_end_matches(".0").replace('.', ",")
}

/// Lê o bloco EXIF (estrutura TIFF, começando em "II"/"MM").
pub fn parse_exif(d: &[u8]) -> Option<Exif> {
    let le = match d.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b = d.get(o..o + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b = d.get(o..o + 4)?;
        let a = [b[0], b[1], b[2], b[3]];
        Some(if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    };
    // (tag, tipo, contagem, posição do valor)
    let entries = |ifd: usize| -> Vec<(u16, u16, u32, usize)> {
        let mut v = Vec::new();
        let Some(n) = u16_at(ifd) else { return v };
        for k in 0..(n as usize).min(512) {
            let e = ifd + 2 + k * 12;
            let (Some(tag), Some(ty), Some(cnt)) = (u16_at(e), u16_at(e + 2), u32_at(e + 4)) else { break };
            let size = match ty {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 => 4,
                5 | 10 | 12 => 8,
                _ => 1,
            } * cnt as usize;
            let pos = if size <= 4 { e + 8 } else { u32_at(e + 8).unwrap_or(0) as usize };
            v.push((tag, ty, cnt, pos));
        }
        v
    };
    let ascii = |pos: usize, cnt: u32| -> String {
        d.get(pos..pos + cnt as usize).map(|b| String::from_utf8_lossy(b).trim_end_matches('\0').trim().to_string()).unwrap_or_default()
    };
    // número em qualquer tipo comum (há arquivos que gravam frações como dois SHORT)
    let number = |ty: u16, cnt: u32, pos: usize| -> Option<f64> {
        let v = match (ty, cnt) {
            (5 | 10, _) => {
                let (n, den) = (u32_at(pos)?, u32_at(pos + 4)?);
                let n = if ty == 10 { n as i32 as f64 } else { n as f64 };
                (den != 0).then(|| n / den as f64)?
            }
            (3, 2) => {
                let (n, den) = (u16_at(pos)?, u16_at(pos + 2)?);
                (den != 0).then(|| n as f64 / den as f64)?
            }
            (3 | 8, _) => u16_at(pos)? as f64,
            (4 | 9, _) => u32_at(pos)? as f64,
            _ => return None,
        };
        v.is_finite().then_some(v)
    };
    let mut x = Exif::default();
    let ifd0 = u32_at(4)? as usize;
    let mut sub = None;
    for (tag, ty, cnt, pos) in entries(ifd0) {
        match tag {
            0x010F => x.make = ascii(pos, cnt),
            0x0110 => x.model = ascii(pos, cnt),
            0x0112 => x.orientation = u16_at(pos).filter(|v| (1..=8).contains(v)).map(|v| v as u8),
            0x0132 if x.taken.is_empty() => x.taken = ascii(pos, cnt),
            0x8769 => sub = u32_at(pos).map(|v| v as usize),
            0x8825 => x.gps = true,
            _ => {
                let _ = ty;
            }
        }
    }
    if let Some(sub) = sub {
        for (tag, ty, cnt, pos) in entries(sub) {
            match tag {
                0x9003 => x.taken = ascii(pos, cnt),
                0x829A => x.exposure = number(ty, cnt, pos),
                0x829D => x.f_number = number(ty, cnt, pos),
                0x8827 => x.iso = number(ty, cnt.min(1), pos).map(|v| v as u32),
                0x920A => x.focal = number(ty, cnt, pos),
                0xA434 => x.lens = ascii(pos, cnt),
                _ => {}
            }
        }
    }
    (!x.is_empty()).then_some(x)
}

/// Bloco EXIF de um JPEG (segmento APP1 "Exif").
fn jpeg_exif(d: &[u8]) -> Option<&[u8]> {
    if !d.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 4 < d.len() && d[i] == 0xFF {
        let m = d[i + 1];
        if m == 0xDA || m == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if m == 0xE1 && d.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            return d.get(i + 10..i + 2 + len);
        }
        i += 2 + len;
    }
    None
}

impl Photo {
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Extensões que o FiIMG abre (associações, navegação na pasta).
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "gif", "webp", "bmp", "dib", "tif", "tiff", "ico", "cur", "heic", "heif", "hif", "avif",
    "jxl", "jxr", "wdp", "hdp", "svg", "svgz", "psd", "tga", "qoi", "exr", "hdr", "dds", "pbm", "pgm", "ppm", "pnm", "pam", "ff", "dng",
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw", "3fr", "erf", "kdc", "mrw", "rwl", "iiq",
    "x3f",
];

/// Extensões de fotos RAW de câmera.
pub const RAW_EXTENSIONS: &[&str] =
    &["dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw", "3fr", "erf", "kdc", "mrw", "rwl", "iiq", "x3f"];

fn ext_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// O arquivo tem extensão de imagem que o FiIMG abre.
pub fn is_image_path(path: &Path) -> bool {
    EXTENSIONS.contains(&ext_of(path).as_str())
}

/// Limite de memória dos quadros de uma animação (acima disso, só o primeiro).
const ANIM_BUDGET: usize = 768 << 20;

/// Abre a imagem; quadros maiores que `max_side` são reduzidos.
pub fn load(path: &Path, max_side: u32) -> Result<Photo> {
    // um decodificador com defeito num arquivo estranho não derruba quem chamou
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load_pixels(path, max_side)));
    let mut p = match r {
        Ok(r) => r?,
        Err(_) => return Err(format!("O arquivo {} está danificado ou num formato inesperado.", file_name(path))),
    };
    if p.exif.is_none() && p.format != "SVG" {
        p.exif = read_exif(path);
    }
    Ok(p)
}

/// EXIF do arquivo: JPEG (APP1), TIFF/RAW (o próprio arquivo) ou o que o
/// decodificador do formato achar (PNG, WebP, HEIC...).
pub fn read_exif(path: &Path) -> Option<Exif> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).ok()?.take(4 << 20).read_to_end(&mut head).ok()?;
    if let Some(b) = jpeg_exif(&head) {
        return parse_exif(b);
    }
    if head.starts_with(b"II") || head.starts_with(b"MM") {
        return parse_exif(&head);
    }
    let r = image::ImageReader::new(Cursor::new(&head)).with_guessed_format().ok()?;
    let mut dec = r.into_decoder().ok()?;
    let raw = dec.exif_metadata().ok()??;
    parse_exif(&raw)
}

fn load_pixels(path: &Path, max_side: u32) -> Result<Photo> {
    let max_side = max_side.max(64);
    let data = std::fs::read(path).map_err(|e| format!("Não foi possível ler {}: {e}", file_name(path)))?;
    if data.is_empty() {
        return Err(format!("O arquivo {} está vazio.", file_name(path)));
    }
    let ext = ext_of(path);
    let format = crate::detect(path).map(|i| i.format).unwrap_or_else(|_| ext.to_ascii_uppercase());

    if format == "SVG" || ext == "svg" || ext == "svgz" || looks_svg(&data) {
        return load_svg(&data, max_side);
    }
    if format == "JXL" || ext == "jxl" {
        if let Ok(p) = load_jxl(&data, max_side) {
            return Ok(p);
        }
    }
    let raw = format == "RAW" || RAW_EXTENSIONS.contains(&ext.as_str());
    if raw {
        if let Some(p) = raw_preview(&data, max_side) {
            return Ok(p);
        }
    }
    if let Some(p) = load_animation(&data, &format, max_side) {
        return Ok(p);
    }
    let mut first_err = match load_with_image(&data, max_side) {
        Ok((img, w, h)) => return Ok(still(img, w, h, &format)),
        Err(e) => Some(e).filter(|e| !e.is_empty()),
    };
    if format == "ICO" || ext == "ico" || ext == "cur" {
        if let Some(p) = ico_largest(&data, max_side) {
            return Ok(p);
        }
    }
    // núcleo C++: stb/libheif/WIC
    match crate::Image::load(path) {
        Ok(img) => {
            let (w, h) = (img.width(), img.height());
            if let Some(mut rgba) = RgbaImage::from_raw(w, h, img.pixels().to_vec()) {
                // o WIC entrega os pixels sem girar: aplica a orientação do EXIF/TIFF
                if raw || format == "TIFF" || format == "JXR" {
                    if let Some(o) = tiff_orientation(&data) {
                        rgba = orient(rgba, o);
                    }
                }
                let (w, h) = rgba.dimensions();
                let img = fit(DynamicImage::ImageRgba8(rgba), max_side);
                return Ok(still(img, w, h, if raw { "RAW" } else { &format }));
            }
        }
        Err(e) => {
            if format == "HEIC" || format == "AVIF" || first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    // FFmpeg (se o módulo estiver instalado): HEIC, AVIF com dav1d etc.
    if let Ok(mut r) = crate::vedit::media::Reader::open(path) {
        if r.info.has_video {
            if let Ok((f, _)) = r.frame(0, max_side, max_side, true) {
                if f.w > 0 && f.h > 0 {
                    let (w, h) = if r.info.width > 0 { (r.info.width, r.info.height) } else { (f.w, f.h) };
                    return Ok(Photo {
                        frames: vec![Frame { rgba: f.px, width: f.w, height: f.h, delay_ms: 0 }],
                        width: w,
                        height: h,
                        format,
                        note: None,
                        exif: None,
                        has_alpha: false,
                    });
                }
            }
        }
    }
    Err(friendly_error(&format, &ext, first_err.unwrap_or_default(), path))
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn friendly_error(format: &str, ext: &str, detail: String, path: &Path) -> String {
    let name = file_name(path);
    match format {
        "HEIC" | "HEIF" => format!(
            "Não foi possível abrir a foto HEIC {name}. Instale o módulo \"Suporte a HEIC/HEIF\" na central do FiLume \
             ou, no Windows, as \"Extensões de Imagem HEIF\" da Microsoft Store."
        ),
        "AVIF" => format!(
            "Não foi possível abrir a imagem AVIF {name}. No Windows, instale a \"Extensão de Vídeo AV1\" da Microsoft Store."
        ),
        "RAW" => format!(
            "Esta foto RAW ({}) não tem prévia embutida e o Windows não tem o codec dela. Instale a \"Extensão de Imagem Bruta\" \
             (Raw Image Extension) da Microsoft Store.",
            ext.to_ascii_uppercase()
        ),
        "JXR" => format!("Não foi possível abrir a imagem JPEG XR {name} (o formato só abre no Windows)."),
        _ if detail.is_empty() => format!("Formato de imagem não suportado: {name}"),
        _ => format!("Não foi possível abrir {name}: {detail}"),
    }
}

fn still(img: DynamicImage, w: u32, h: u32, format: &str) -> Photo {
    let rgba = img.into_rgba8();
    let (fw, fh) = rgba.dimensions();
    let has_alpha = rgba.pixels().any(|p| p[3] < 255);
    Photo {
        frames: vec![Frame { rgba: rgba.into_raw(), width: fw, height: fh, delay_ms: 0 }],
        width: w,
        height: h,
        format: format.to_string(),
        note: None,
        exif: None,
        has_alpha,
    }
}

/// Reduz para caber em `max_side` (média por área: rápida e sem serrilhado).
fn fit(img: DynamicImage, max_side: u32) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_side && h <= max_side {
        return img;
    }
    let s = max_side as f64 / w.max(h) as f64;
    let (nw, nh) = (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1));
    DynamicImage::ImageRgba8(image::imageops::thumbnail(&img.into_rgba8(), nw, nh))
}

fn load_with_image(data: &[u8], max_side: u32) -> std::result::Result<(DynamicImage, u32, u32), String> {
    let reader = image::ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    if reader.format().is_none() {
        return Err(String::new());
    }
    let mut dec = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let (w, h) = (img.width(), img.height());
    Ok((fit(img, max_side), w, h))
}

/// GIF/WebP/APNG com mais de um quadro.
fn load_animation(data: &[u8], format: &str, max_side: u32) -> Option<Photo> {
    let frames: Vec<image::Frame> = match format {
        "GIF" => image::codecs::gif::GifDecoder::new(Cursor::new(data)).ok()?.into_frames().take(5000).collect::<std::result::Result<_, _>>().ok()?,
        "WEBP" => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(data)).ok()?;
            if !d.has_animation() {
                return None;
            }
            d.into_frames().take(5000).collect::<std::result::Result<_, _>>().ok()?
        }
        "PNG" => {
            let d = image::codecs::png::PngDecoder::new(Cursor::new(data)).ok()?;
            if !d.is_apng().ok()? {
                return None;
            }
            d.apng().ok()?.into_frames().take(5000).collect::<std::result::Result<_, _>>().ok()?
        }
        _ => return None,
    };
    if frames.len() < 2 {
        return None;
    }
    let (w, h) = frames[0].buffer().dimensions();
    let bytes = w as usize * h as usize * 4 * frames.len();
    let keep = if bytes > ANIM_BUDGET { 1 } else { frames.len() };
    let out: Vec<Frame> = frames
        .into_iter()
        .take(keep)
        .map(|f| {
            let (n, d) = f.delay().numer_denom_ms();
            // como os navegadores: quadros "instantâneos" duram 100 ms
            let ms = if d == 0 { 100 } else { n / d };
            let ms = if ms <= 10 { 100 } else { ms };
            let img = fit(DynamicImage::ImageRgba8(f.into_buffer()), max_side).into_rgba8();
            let (fw, fh) = img.dimensions();
            Frame { rgba: img.into_raw(), width: fw, height: fh, delay_ms: ms }
        })
        .collect();
    let has_alpha = out.iter().any(|f| f.rgba.chunks_exact(4).any(|p| p[3] < 255));
    Some(Photo { frames: out, width: w, height: h, format: format.to_string(), note: None, exif: None, has_alpha })
}

fn looks_svg(data: &[u8]) -> bool {
    if data.starts_with(&[0x1F, 0x8B]) {
        return false;
    }
    let head = &data[..data.len().min(4096)];
    std::str::from_utf8(head).map(|s| s.contains("<svg")).unwrap_or(false)
}

fn svg_fonts() -> std::sync::Arc<resvg::usvg::fontdb::Database> {
    static DB: std::sync::OnceLock<std::sync::Arc<resvg::usvg::fontdb::Database>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        std::sync::Arc::new(db)
    })
    .clone()
}

fn load_svg(data: &[u8], max_side: u32) -> Result<Photo> {
    use resvg::{tiny_skia, usvg};
    // as fontes do sistema só são lidas se o desenho tiver texto (custa ~1 s na 1ª vez)
    let has_text = data.starts_with(&[0x1F, 0x8B]) || data.windows(5).any(|w| w == b"<text");
    let mut opt = usvg::Options::default();
    if has_text {
        opt.fontdb = svg_fonts();
    }
    let tree = usvg::Tree::from_data(data, &opt).map_err(|e| format!("SVG inválido: {e}"))?;
    let size = tree.size();
    let (sw, sh) = (size.width().max(1.0), size.height().max(1.0));
    // vetorial: desenha com folga para o zoom (no mínimo 1600 px no lado maior)
    let long = sw.max(sh);
    let cap = max_side.min(4096) as f32;
    let target = (long * 2.0).max(1600.0).min(cap);
    let s = target / long;
    let (w, h) = (((sw * s).round() as u32).max(1), ((sh * s).round() as u32).max(1));
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("SVG grande demais")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    // tiny-skia usa alfa pré-multiplicado
    let mut rgba = pm.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Ok(Photo {
        frames: vec![Frame { rgba, width: w, height: h, delay_ms: 0 }],
        width: sw.round() as u32,
        height: sh.round() as u32,
        format: "SVG".into(),
        note: None,
        exif: None,
        has_alpha: true,
    })
}

fn load_jxl(data: &[u8], max_side: u32) -> Result<Photo> {
    use jxl_oxide::JxlImage;
    let img = JxlImage::builder().read(Cursor::new(data)).map_err(|e| format!("JPEG XL inválido: {e}"))?;
    let render = img.render_frame(0).map_err(|e| format!("JPEG XL: {e}"))?;
    let fb = render.image_all_channels();
    let (w, h, ch) = (fb.width() as u32, fb.height() as u32, fb.channels());
    let buf = fb.buf();
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    for px in buf.chunks_exact(ch) {
        match ch {
            1 => rgba.extend_from_slice(&[to8(px[0]), to8(px[0]), to8(px[0]), 255]),
            2 => rgba.extend_from_slice(&[to8(px[0]), to8(px[0]), to8(px[0]), to8(px[1])]),
            3 => rgba.extend_from_slice(&[to8(px[0]), to8(px[1]), to8(px[2]), 255]),
            _ => rgba.extend_from_slice(&[to8(px[0]), to8(px[1]), to8(px[2]), to8(px[3])]),
        }
    }
    let img = RgbaImage::from_raw(w, h, rgba).ok_or("JPEG XL: dados incompletos")?;
    Ok(still(fit(DynamicImage::ImageRgba8(img), max_side), w, h, "JXL"))
}

/// ICO/CUR: a maior entrada do diretório (PNG de qualquer tipo ou BMP).
fn ico_largest(data: &[u8], max_side: u32) -> Option<Photo> {
    let n = u16::from_le_bytes([*data.get(4)?, *data.get(5)?]) as usize;
    let mut best: Option<(u32, usize, usize, usize)> = None; // (área, início, tamanho, entrada)
    for k in 0..n.min(256) {
        let e = data.get(6 + k * 16..6 + k * 16 + 16)?;
        let w = if e[0] == 0 { 256 } else { e[0] as u32 };
        let h = if e[1] == 0 { 256 } else { e[1] as u32 };
        let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        if off.checked_add(len).is_some_and(|end| end <= data.len()) && best.is_none_or(|(a, _, _, _)| w * h > a) {
            best = Some((w * h, off, len, k));
        }
    }
    let (_, off, len, k) = best?;
    let entry = &data[off..off + len];
    let img = if entry.starts_with(b"\x89PNG") {
        image::load_from_memory_with_format(entry, image::ImageFormat::Png).ok()?
    } else {
        // entrada BMP: monta um ICO de uma entrada só para o decodificador
        let mut one = vec![0, 0, 1, 0, 1, 0];
        one.extend_from_slice(&data[6 + k * 16..6 + k * 16 + 8]);
        one.extend_from_slice(&(len as u32).to_le_bytes());
        one.extend_from_slice(&22u32.to_le_bytes());
        one.extend_from_slice(entry);
        image::load_from_memory_with_format(&one, image::ImageFormat::Ico).ok()?
    };
    let (w, h) = (img.width(), img.height());
    Some(still(fit(img, max_side), w, h, "ICO"))
}

/// A maior prévia JPEG embutida num RAW (quase todas as câmeras gravam uma
/// do tamanho do sensor, ou perto disso), já girada pela orientação do RAW.
fn raw_preview(data: &[u8], max_side: u32) -> Option<Photo> {
    let mut best: Option<(usize, u32, u32)> = None; // (início, w, h)
    let mut i = 0;
    let mut tries = 0;
    while i + 4 < data.len() && tries < 64 {
        if data[i] == 0xFF && data[i + 1] == 0xD8 && data[i + 2] == 0xFF {
            tries += 1;
            if let Some((w, h)) = jpeg_size(&data[i..]) {
                if best.is_none_or(|(_, bw, bh)| (w as u64 * h as u64) > (bw as u64 * bh as u64)) {
                    best = Some((i, w, h));
                }
            }
        }
        i += 1;
    }
    let (start, w, h) = best?;
    if w.max(h) < 320 {
        return None; // só miniatura: melhor tentar o codec do sistema
    }
    let img = image::load_from_memory_with_format(&data[start..], image::ImageFormat::Jpeg).ok()?;
    let mut rgba = img.into_rgba8();
    if let Some(o) = tiff_orientation(data) {
        rgba = orient(rgba, o);
    }
    let (w, h) = rgba.dimensions();
    let mut p = still(fit(DynamicImage::ImageRgba8(rgba), max_side), w, h, "RAW");
    p.note = Some("Prévia JPEG embutida no arquivo RAW".into());
    Some(p)
}

/// Dimensões de um JPEG lendo só os marcadores (sem decodificar).
fn jpeg_size(d: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < d.len() {
        if d[i] != 0xFF {
            return None;
        }
        let m = d[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if (0xC0..=0xCF).contains(&m) && m != 0xC4 && m != 0xC8 && m != 0xCC {
            let h = u16::from_be_bytes([d[i + 5], d[i + 6]]) as u32;
            let w = u16::from_be_bytes([d[i + 7], d[i + 8]]) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
        if len < 2 {
            return None;
        }
        i += 2 + len;
    }
    None
}

/// Orientação (tag 0x0112) do primeiro IFD de um arquivo TIFF/RAW.
pub fn tiff_orientation(d: &[u8]) -> Option<u8> {
    let le = match d.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b = d.get(o..o + 2)?;
        Some(if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b = d.get(o..o + 4)?;
        let a = [b[0], b[1], b[2], b[3]];
        Some(if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    };
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    for k in 0..n.min(512) {
        let e = ifd + 2 + k * 12;
        if u16_at(e)? == 0x0112 {
            let v = u16_at(e + 8)?;
            return (1..=8).contains(&v).then_some(v as u8);
        }
    }
    None
}

fn orient(img: RgbaImage, o: u8) -> RgbaImage {
    match image::metadata::Orientation::from_exif(o) {
        Some(or) => {
            let mut d = DynamicImage::ImageRgba8(img);
            d.apply_orientation(or);
            d.into_rgba8()
        }
        None => img,
    }
}

/// Outras imagens da mesma pasta, em ordem natural de nome (para ←/→).
pub fn siblings(path: &Path) -> Vec<std::path::PathBuf> {
    let Some(dir) = path.parent() else { return vec![path.to_path_buf()] };
    let mut v: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && is_image_path(p)).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    if !v.iter().any(|p| p == path) {
        v.push(path.to_path_buf());
    }
    v
}

/// Ordem "natural": IMG_2 antes de IMG_10, sem diferenciar maiúsculas.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(c) = y.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    y.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["IMG_10.jpg", "img_2.png", "IMG_1.jpg", "a.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["a.png", "IMG_1.jpg", "img_2.png", "IMG_10.jpg"]);
    }

    #[test]
    fn tiff_orientation_reads_ifd0() {
        // II*\0, IFD em 8, 1 entrada: 0x0112 SHORT 1 = 6
        let mut d = b"II*\0\x08\0\0\0".to_vec();
        d.extend_from_slice(&[1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(tiff_orientation(&d), Some(6));
        let x = parse_exif(&d).unwrap();
        assert_eq!(x.orientation, Some(6));
    }

    #[test]
    fn exif_labels() {
        let x = Exif { make: "Canon".into(), model: "Canon EOS R6".into(), taken: "2024:05:01 12:30:45".into(), exposure: Some(0.008), f_number: Some(2.8), iso: Some(400), focal: Some(35.0), ..Default::default() };
        assert_eq!(x.camera(), "Canon EOS R6");
        assert_eq!(x.taken_label(), "01/05/2024 12:30");
        assert_eq!(x.exposure_label(), "1/125 s · f/2,8 · ISO 400 · 35 mm");
        let y = Exif { make: "SONY".into(), model: "ILCE-7M3".into(), ..Default::default() };
        assert_eq!(y.camera(), "SONY ILCE-7M3");
    }
}
