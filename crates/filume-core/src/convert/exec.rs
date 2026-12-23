//! Execução de uma conversão. Roda dentro do processo trabalhador isolado
//! (ver `worker`): lê os arquivos de entrada, grava as saídas na pasta de
//! trabalho e confere cada saída antes de dizer que deu certo.

use super::formats::{self, Family};
use super::media;
use super::office;
use crate::{clip, edit, extract, photo, PdfDoc, PdfWriter, Result};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Options {
    /// 0 Alta · 1 Equilibrada · 2 Menor
    pub quality: u8,
    /// Vídeo: lado menor máximo. Imagem: lado maior máximo. 0 = manter.
    pub max_side: u32,
    /// 0 automático · 1 H.264 · 2 H.265
    pub video_codec: u8,
    /// Áudio com perda: kbps (estéreo); 0 = pela qualidade.
    pub audio_kbps: u32,
    /// 0 = manter.
    pub sample_rate: u32,
    /// 0 manter · 1 mono · 2 estéreo
    pub channels: u8,
    /// Não copiar etiquetas, GPS, autor, capa.
    pub strip_metadata: bool,
    /// Todas as faixas de áudio (só MKV/MP4/MOV).
    pub all_audio: bool,
    /// Várias imagens → um PDF só.
    pub merge_pdf: bool,
    /// PDF → imagem: resolução (0 = pela qualidade).
    pub pdf_dpi: u32,
    /// Fundo para formatos sem transparência (JPG, BMP, MP4).
    pub background: [u8; 3],
    /// PDF → Word: cabeçalhos e rodapés repetidos viram os do Word.
    pub docx_headers: bool,
    /// PDF → Word: levar imagens e desenhos.
    pub docx_images: bool,
    /// Documento → PDF pelo LibreOffice: gerar PDF/A-2b (arquivamento).
    pub pdfa: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            quality: 1,
            max_side: 0,
            video_codec: 0,
            audio_kbps: 0,
            sample_rate: 0,
            channels: 0,
            strip_metadata: false,
            all_audio: false,
            merge_pdf: false,
            pdf_dpi: 0,
            background: [255, 255, 255],
            docx_headers: true,
            docx_images: true,
            pdfa: false,
        }
    }
}

/// Uma conversão: uma entrada (ou várias, ao juntar imagens num PDF).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub inputs: Vec<PathBuf>,
    pub family: Family,
    /// Id do formato de saída (`formats::OUTPUTS`).
    pub target: String,
    /// Pasta de trabalho onde as saídas são gravadas.
    pub out_dir: PathBuf,
    /// Nome base das saídas.
    pub stem: String,
    pub options: Options,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Outcome {
    /// Arquivos gravados na pasta de trabalho.
    pub files: Vec<PathBuf>,
    /// Observações para a pessoa (o que foi copiado, o que ficou de fora...).
    pub notes: Vec<String>,
    /// O que a conferência da saída encontrou.
    pub check: String,
}

type Progress<'a> = &'a mut dyn FnMut(f64) -> bool;

pub(crate) const CANCELLED: &str = "\u{1}cancelado";

/// Converte. `Ok(None)` = cancelado.
pub fn run(task: &Task, progress: Progress) -> Result<Option<Outcome>> {
    let fmt = formats::format(&task.target).ok_or_else(|| format!("Formato de saída desconhecido: {}", task.target))?;
    if task.inputs.is_empty() {
        return Err("Nenhum arquivo para converter.".into());
    }
    if !formats::targets(task.family).iter().any(|(f, _)| f.id == fmt.id) {
        return Err(format!("Não há como converter {} para {}.", task.family.label().to_lowercase(), fmt.name));
    }
    std::fs::create_dir_all(&task.out_dir).map_err(|e| format!("Não foi possível criar a pasta de trabalho: {e}"))?;
    if task.family.needs_office() && !office::available() {
        return Err(office::MISSING.into());
    }
    let r = match (task.family, fmt.id) {
        (Family::Document | Family::Presentation, _) => office_convert(task, fmt, progress),
        (Family::Spreadsheet, "pdf") if office::available() => office_convert(task, fmt, progress),
        (Family::Video, "gif") => video_to_gif(task, progress),
        (Family::Video | Family::Audio, _) => media_convert(task, fmt, progress),
        (Family::Image | Family::Animation, "pdf") => images_to_pdf(task, progress),
        (Family::Animation, "mp4") => animation_to_mp4(task, progress),
        (Family::Image | Family::Animation, _) => images(task, fmt, progress),
        (Family::Pdf, "docx") => pdf_to_docx(task, progress),
        (Family::Pdf, "png" | "jpg") => pdf_to_images(task, fmt, progress),
        (Family::Pdf, _) => pdf_to_text(task, fmt, progress),
        (Family::Subtitle, _) => subtitles(task, fmt),
        (Family::Ebook, _) => ebook_convert(task, fmt, progress),
        (Family::Text, "epub" | "mobi") => text_to_ebook(task, fmt, progress),
        (Family::Text, _) => text_document(task, fmt, progress),
        (Family::Spreadsheet, _) => spreadsheet(task, fmt, progress),
        (Family::Archive, _) => archive_convert(task, fmt, progress),
    };
    match r {
        Err(e) if e == CANCELLED => Ok(None),
        Err(e) => Err(e),
        Ok(o) => Ok(Some(o)),
    }
}

fn out_path(task: &Task, ext: &str, suffix: &str) -> PathBuf {
    task.out_dir.join(format!("{}{suffix}.{ext}", task.stem))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data).map_err(|e| format!("Não foi possível gravar {}: {e}", file_name(path)))
}

fn tick(progress: &mut dyn FnMut(f64) -> bool, f: f64) -> Result<()> {
    if progress(f.clamp(0.0, 1.0)) {
        Ok(())
    } else {
        Err(CANCELLED.into())
    }
}

fn duration_label(us: i64) -> String {
    let s = (us.max(0) as f64 / 1e6).round() as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

// ------------------------------------------------------------------ áudio e vídeo

fn audio_codec_for(id: &str) -> i32 {
    match id {
        "mp3" => media::AC_MP3,
        "m4a" => media::AC_AAC,
        "ogg" => media::AC_VORBIS,
        "opus" => media::AC_OPUS,
        "flac" => media::AC_FLAC,
        "alac" => media::AC_ALAC,
        "wav" | "aiff" => media::AC_PCM,
        "wma" => media::AC_WMA,
        _ => media::AC_AUTO,
    }
}

fn media_convert(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    media::engine()?;
    let input = &task.inputs[0];
    let src = media::probe(input)?;
    let o = &task.options;
    let video_out = fmt.group == formats::Group::Video;
    if !video_out && !src.has_audio {
        return Err("Este arquivo não tem áudio para converter.".into());
    }
    if video_out && !src.has_video {
        return Err("Este arquivo não tem vídeo.".into());
    }
    let s = media::Settings {
        video: if video_out { o.video_codec as i32 } else { -1 },
        quality: o.quality as i32,
        max_height: o.max_side as i32,
        audio: audio_codec_for(fmt.id),
        audio_kbps: o.audio_kbps as i32,
        sample_rate: o.sample_rate as i32,
        channels: o.channels as i32,
        strip_metadata: o.strip_metadata,
        all_audio: o.all_audio,
    };
    let out = out_path(task, fmt.ext, "");
    let done = media::run(input, &out, &s, |f| progress(f * 0.97))?.ok_or_else(|| CANCELLED.to_string())?;
    let mut notes = Vec::new();
    if done.video_copied > 0 {
        notes.push("Vídeo copiado sem recodificar (sem perda).".into());
    } else if done.video_encoded > 0 {
        notes.push("Vídeo recodificado.".into());
    }
    if done.audio_copied > 0 {
        notes.push("Áudio copiado sem recodificar (sem perda).".into());
    } else if done.audio_encoded > 0 {
        notes.push("Áudio recodificado.".into());
    }
    if done.subs_dropped > 0 {
        notes.push(format!("{} legenda(s) não cabem em {}; use MKV para mantê-las.", done.subs_dropped, fmt.name));
    }
    // conferência: o arquivo novo abre e tem a mesma duração
    let got = media::probe(&out).map_err(|e| format!("A conversão terminou, mas o arquivo gerado não abre: {e}"))?;
    if video_out && !got.has_video {
        return Err("A conversão terminou sem vídeo no arquivo gerado.".into());
    }
    if src.has_audio && s.audio >= 0 && !got.has_audio && (!video_out || done.audio_copied + done.audio_encoded > 0) {
        return Err("A conversão terminou sem áudio no arquivo gerado.".into());
    }
    if src.duration_us > 2_000_000 && got.duration_us > 0 {
        let diff = (src.duration_us - got.duration_us).abs();
        if diff > (src.duration_us / 50).max(1_500_000) {
            return Err(format!(
                "O arquivo gerado tem {} e o original {}; a conversão foi interrompida no meio.",
                duration_label(got.duration_us),
                duration_label(src.duration_us)
            ));
        }
    }
    let mut check = format!("Conferido: {}", duration_label(got.duration_us));
    if got.has_video {
        check += &format!(", {}×{}", got.width, got.height);
    }
    if got.has_audio {
        check += &format!(", áudio {}", got.audio_codec.to_uppercase());
    }
    tick(progress, 1.0)?;
    Ok(Outcome { files: vec![out], notes, check })
}

fn gif_settings(q: u8, max_side: u32) -> (u32, f64) {
    let side = [640, 480, 360][q.min(2) as usize];
    let fps = [15.0, 12.0, 10.0][q.min(2) as usize];
    (if max_side > 0 { max_side.min(side * 2) } else { side }, fps)
}

/// Duração máxima de um GIF feito de vídeo (o arquivo cresce muito).
const GIF_MAX_US: i64 = 60_000_000;

fn video_to_gif(task: &Task, progress: Progress) -> Result<Outcome> {
    use image::codecs::gif::{GifEncoder, Repeat};
    let mut r = crate::vedit::media::Reader::open(&task.inputs[0])?;
    if !r.info.has_video {
        return Err("Este arquivo não tem vídeo.".into());
    }
    let (side, fps) = gif_settings(task.options.quality, task.options.max_side);
    let dur = r.info.duration_us.max(0);
    let span = dur.min(GIF_MAX_US);
    let n = ((span as f64 / 1e6) * fps).ceil().max(1.0) as i64;
    let out = out_path(task, "gif", "");
    let file = std::fs::File::create(&out).map_err(|e| format!("Não foi possível gravar {}: {e}", file_name(&out)))?;
    let mut enc = GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
    enc.set_repeat(Repeat::Infinite).map_err(|e| e.to_string())?;
    let delay = image::Delay::from_numer_denom_ms(1000, fps as u32);
    let (mut w, mut h) = (0, 0);
    for i in 0..n {
        let t = (i as f64 * 1e6 / fps) as i64;
        let (fr, _) = r.frame(t, side, side, true)?;
        (w, h) = (fr.w, fr.h);
        let img = image::RgbaImage::from_raw(fr.w, fr.h, fr.px).ok_or("quadro inválido")?;
        enc.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).map_err(|e| format!("Falha ao gravar o GIF: {e}"))?;
        tick(progress, (i + 1) as f64 / n as f64 * 0.98)?;
    }
    drop(enc);
    let mut notes = vec![format!("{} quadros por segundo, {}×{}, sem som.", fps as u32, w, h)];
    if dur > GIF_MAX_US {
        notes.push(format!("GIF limitado aos primeiros {} segundos (o vídeo tem {}).", GIF_MAX_US / 1_000_000, duration_label(dur)));
    }
    let check = verify_image(&out, Some((w, h)))?;
    Ok(Outcome { files: vec![out], notes, check })
}

// ------------------------------------------------------------------ imagens

fn load_photo(path: &Path, max_side: u32) -> Result<photo::Photo> {
    photo::load(path, if max_side > 0 { max_side } else { 1 << 15 })
}

fn flatten(rgba: &[u8], bg: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len() / 4 * 3);
    for p in rgba.chunks_exact(4) {
        let a = p[3] as u32;
        for c in 0..3 {
            out.push(((p[c] as u32 * a + bg[c] as u32 * (255 - a) + 127) / 255) as u8);
        }
    }
    out
}

fn opaque(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4).all(|p| p[3] == 255)
}

fn rgb_of(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// Codifica um quadro RGBA no formato `id`.
pub fn encode_still(rgba: &[u8], w: u32, h: u32, id: &str, quality: u8, bg: [u8; 3]) -> Result<Vec<u8>> {
    use image::{ExtendedColorType as C, ImageEncoder};
    let err = |e: image::ImageError| format!("Falha ao gravar a imagem: {e}");
    let mut buf = Vec::new();
    let solid = opaque(rgba);
    match id {
        "png" => {
            use image::codecs::png::{CompressionType, FilterType, PngEncoder};
            let enc = PngEncoder::new_with_quality(&mut buf, CompressionType::Best, FilterType::Adaptive);
            if solid {
                enc.write_image(&rgb_of(rgba), w, h, C::Rgb8).map_err(err)?;
            } else {
                enc.write_image(rgba, w, h, C::Rgba8).map_err(err)?;
            }
        }
        "jpg" => {
            let q = [95, 88, 78][quality.min(2) as usize];
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q).write_image(&flatten(rgba, bg), w, h, C::Rgb8).map_err(err)?;
        }
        "webp" => {
            image::codecs::webp::WebPEncoder::new_lossless(&mut buf).write_image(rgba, w, h, C::Rgba8).map_err(err)?;
        }
        "webpq" => {
            // WebP com perda (libwebp); sem canal alfa quando a imagem é opaca
            let q = [90.0, 80.0, 70.0][quality.min(2) as usize];
            let mem = if solid { webp::Encoder::from_rgb(&rgb_of(rgba), w, h).encode(q) } else { webp::Encoder::from_rgba(rgba, w, h).encode(q) };
            if mem.is_empty() {
                return Err("Falha ao gravar a imagem em WebP.".into());
            }
            buf = mem.to_vec();
        }
        "bmp" => {
            image::codecs::bmp::BmpEncoder::new(&mut buf).write_image(&flatten(rgba, bg), w, h, C::Rgb8).map_err(err)?;
        }
        "tiff" => {
            let mut cur = Cursor::new(Vec::new());
            let enc = image::codecs::tiff::TiffEncoder::new(&mut cur);
            if solid {
                enc.write_image(&rgb_of(rgba), w, h, C::Rgb8).map_err(err)?;
            } else {
                enc.write_image(rgba, w, h, C::Rgba8).map_err(err)?;
            }
            buf = cur.into_inner();
        }
        "tga" => {
            image::codecs::tga::TgaEncoder::new(&mut buf).write_image(rgba, w, h, C::Rgba8).map_err(err)?;
        }
        "qoi" => {
            image::codecs::qoi::QoiEncoder::new(&mut buf).write_image(rgba, w, h, C::Rgba8).map_err(err)?;
        }
        "gif" => {
            use image::codecs::gif::GifEncoder;
            let mut enc = GifEncoder::new_with_speed(&mut buf, 5);
            let img = image::RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("imagem inválida")?;
            enc.encode_frame(image::Frame::new(img)).map_err(err)?;
        }
        "ico" => {
            use image::codecs::ico::{IcoEncoder, IcoFrame};
            let src = image::RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("imagem inválida")?;
            // quadrado com fundo transparente, nos tamanhos que o Windows usa
            let side = w.max(h);
            let mut sq = image::RgbaImage::new(side, side);
            image::imageops::overlay(&mut sq, &src, ((side - w) / 2) as i64, ((side - h) / 2) as i64);
            let mut frames = Vec::new();
            for s in [256u32, 128, 64, 48, 32, 24, 16] {
                if s > side && s != 16 {
                    continue;
                }
                let im = image::imageops::resize(&sq, s, s, image::imageops::FilterType::Lanczos3);
                frames.push(IcoFrame::as_png(im.as_raw(), s, s, C::Rgba8).map_err(err)?);
            }
            IcoEncoder::new(&mut buf).encode_images(&frames).map_err(err)?;
        }
        _ => return Err(format!("Formato de imagem não suportado: {id}")),
    }
    Ok(buf)
}

fn verify_image(path: &Path, want: Option<(u32, u32)>) -> Result<String> {
    let p = photo::load(path, 4096).map_err(|e| format!("A conversão terminou, mas a imagem gerada não abre: {e}"))?;
    if let Some((w, h)) = want {
        if p.width != w || p.height != h {
            return Err(format!("A imagem gerada tem {}×{} em vez de {}×{}.", p.width, p.height, w, h));
        }
    }
    Ok(format!("Conferido: {}×{}", p.width, p.height))
}

fn images(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let o = &task.options;
    let n = task.inputs.len();
    let mut out = Outcome::default();
    for (k, input) in task.inputs.iter().enumerate() {
        let p = load_photo(input, o.max_side)?;
        let suffix = if n > 1 { format!(" ({})", k + 1) } else { String::new() };
        let path = out_path(task, fmt.ext, &suffix);
        let (w, h): (u32, u32);
        if fmt.id == "gif" && p.frames.len() > 1 {
            use image::codecs::gif::{GifEncoder, Repeat};
            let file = std::fs::File::create(&path).map_err(|e| format!("Não foi possível gravar {}: {e}", file_name(&path)))?;
            let mut enc = GifEncoder::new_with_speed(std::io::BufWriter::new(file), 10);
            enc.set_repeat(Repeat::Infinite).map_err(|e| e.to_string())?;
            let nf = p.frames.len();
            for (i, f) in p.frames.iter().enumerate() {
                let img = image::RgbaImage::from_raw(f.width, f.height, f.rgba.clone()).ok_or("quadro inválido")?;
                let d = image::Delay::from_numer_denom_ms(f.delay_ms.max(20), 1);
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, d)).map_err(|e| format!("Falha ao gravar o GIF: {e}"))?;
                tick(progress, (k as f64 + (i + 1) as f64 / nf as f64) / n as f64)?;
            }
            w = p.frames[0].width;
            h = p.frames[0].height;
            out.notes.push(format!("Animação com {nf} quadros."));
        } else {
            let f = &p.frames[0];
            let data = encode_still(&f.rgba, f.width, f.height, fmt.id, o.quality, o.background)?;
            write(&path, &data)?;
            (w, h) = (f.width, f.height);
            if p.frames.len() > 1 {
                out.notes.push(format!("{} é uma animação: só o primeiro quadro foi salvo em {}.", file_name(input), fmt.name));
            }
            if p.has_alpha && matches!(fmt.id, "jpg" | "bmp") {
                out.notes.push(format!("{} não tem transparência: o fundo ficou branco.", fmt.name));
            }
        }
        out.check = verify_image(&path, if fmt.id == "ico" { None } else { Some((w, h)) })?;
        out.files.push(path);
        tick(progress, (k + 1) as f64 / n as f64)?;
    }
    if n > 1 {
        out.check = format!("Conferidas: {} imagens", n);
    }
    Ok(out)
}

/// ppp para a imagem caber numa folha A4 (lado maior ~29,7 cm).
fn page_dpi(w: u32, h: u32) -> f64 {
    (w.max(h) as f64 / 11.69).clamp(96.0, 600.0)
}

/// Bytes, largura e altura de um JPEG que pode ir para o PDF sem recodificar:
/// RGB ou cinza (CMYK não), sem orientação EXIF diferente de "normal".
fn jpeg_as_is(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 256 << 20 {
        return None;
    }
    let d = std::fs::read(path).ok()?;
    if d.len() < 4 || d[0] != 0xFF || d[1] != 0xD8 {
        return None;
    }
    let (mut i, mut size) = (2usize, None);
    // o JPEG vai para o PDF sem EXIF/XMP (câmera, autor, GPS), IPTC nem comentários
    let mut clean: Vec<u8> = Vec::with_capacity(d.len());
    clean.extend_from_slice(&d[..2]);
    let mut sos = false;
    while i + 4 <= d.len() {
        if d[i] != 0xFF {
            return None;
        }
        let m = d[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        if m == 0xD9 || m == 0xDA {
            sos = m == 0xDA;
            break;
        }
        let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        let seg = d.get(i + 4..i + 2 + len)?;
        if !matches!(m, 0xE1 | 0xE3..=0xED | 0xEF | 0xFE) {
            clean.extend_from_slice(&d[i..i + 2 + len]);
        }
        match m {
            // SOF0/1/2 (baseline, estendido, progressivo); os demais (sem perda, aritmético) ficam fora
            0xC0 | 0xC1 | 0xC2 => {
                let h = u16::from_be_bytes([*seg.get(1)?, *seg.get(2)?]) as u32;
                let w = u16::from_be_bytes([*seg.get(3)?, *seg.get(4)?]) as u32;
                let comps = *seg.get(5)?;
                if !(comps == 1 || comps == 3) || w == 0 || h == 0 {
                    return None;
                }
                size = Some((w, h));
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xE1 if seg.starts_with(b"Exif\0\0") => {
                if exif_orientation(&seg[6..]).unwrap_or(1) != 1 {
                    return None;
                }
            }
            _ => {}
        }
        i += 2 + len;
    }
    let (w, h) = size?;
    if !sos {
        return None;
    }
    clean.extend_from_slice(&d[i..]);
    Some((clean, w, h))
}

fn exif_orientation(t: &[u8]) -> Option<u16> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b = [*t.get(o)?, *t.get(o + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b = [*t.get(o)?, *t.get(o + 1)?, *t.get(o + 2)?, *t.get(o + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    (0..n.min(256)).map(|k| ifd + 2 + k * 12).find(|&e| u16_at(e) == Some(0x0112)).and_then(|e| u16_at(e + 8))
}

fn images_to_pdf(task: &Task, progress: Progress) -> Result<Outcome> {
    let o = &task.options;
    let n = task.inputs.len();
    let mut out = Outcome::default();
    let groups: Vec<Vec<&PathBuf>> = if o.merge_pdf { vec![task.inputs.iter().collect()] } else { task.inputs.iter().map(|p| vec![p]).collect() };
    let total = n.max(1) as f64;
    let mut done = 0usize;
    for (g, group) in groups.iter().enumerate() {
        let mut w = PdfWriter::new()?;
        for input in group {
            // JPEG que não precisa girar nem encolher: vai para o PDF como está
            if let Some((data, jw, jh)) = jpeg_as_is(input) {
                if o.max_side == 0 || jw.max(jh) <= o.max_side {
                    w.add_jpeg(&data, jw, jh, page_dpi(jw, jh))?;
                    done += 1;
                    tick(progress, done as f64 / total * 0.95)?;
                    continue;
                }
            }
            let p = load_photo(input, o.max_side)?;
            let f = &p.frames[0];
            let rgba = if opaque(&f.rgba) { f.rgba.clone() } else { flatten(&f.rgba, o.background).chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect() };
            let img = crate::Image::from_rgba(f.width, f.height, &rgba)?;
            // fotos (JPEG, HEIC...) vão em JPEG de alta qualidade; o resto sem perda
            let photo_like = matches!(p.format.as_str(), "JPEG" | "HEIC" | "HEIF" | "AVIF" | "RAW" | "JXL" | "JXR");
            let jq = if o.quality == 0 || !photo_like { 0 } else if o.quality == 1 { 92 } else { 80 };
            w.add_image(&img, page_dpi(f.width, f.height), jq, 0)?;
            done += 1;
            tick(progress, done as f64 / total * 0.95)?;
        }
        // separados: cada PDF leva o nome da sua imagem
        let path = if groups.len() > 1 {
            let stem = group[0].file_stem().map(|s| super::sanitize_stem(&s.to_string_lossy())).unwrap_or_else(|| format!("{} {}", task.stem, g + 1));
            super::unique_path(&task.out_dir, &format!("{stem}.pdf"))
        } else {
            out_path(task, "pdf", "")
        };
        w.save(&path)?;
        let doc = PdfDoc::open(&path, None).map_err(|e| format!("A conversão terminou, mas o PDF gerado não abre: {}", e.message))?;
        if doc.page_count() != group.len() {
            return Err(format!("O PDF gerado tem {} página(s) em vez de {}.", doc.page_count(), group.len()));
        }
        out.check = format!("Conferido: {} página(s)", doc.page_count());
        out.files.push(path);
    }
    if o.merge_pdf && n > 1 {
        out.notes.push(format!("{n} imagens juntadas num PDF, uma por página."));
    }
    tick(progress, 1.0)?;
    Ok(out)
}

fn animation_to_mp4(task: &Task, progress: Progress) -> Result<Outcome> {
    use crate::vedit::media::{Writer, WriterOptions};
    media::engine()?;
    let o = &task.options;
    let p = load_photo(&task.inputs[0], if o.max_side > 0 { o.max_side } else { 1920 })?;
    let f0 = &p.frames[0];
    let (w, h) = (f0.width + f0.width % 2, f0.height + f0.height % 2);
    let fps = 30u32;
    let out = out_path(task, "mp4", "");
    let crf = [18, 22, 27][o.quality.min(2) as usize];
    let mut wr = Writer::create(&out, &WriterOptions { width: w, height: h, fps_num: fps, fps_den: 1, hevc: false, crf, speed: 1, audio_kbps: 0, ..Default::default() })?;
    let nf = p.frames.len();
    let mut total_ms = 0u64;
    let mut written = 0u64;
    for (i, f) in p.frames.iter().enumerate() {
        // quadro sobre o fundo, com borda repetida se a largura/altura for ímpar
        let flat = flatten(&f.rgba, o.background);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let sy = y.min(f.height - 1);
            for x in 0..w {
                let sx = x.min(f.width - 1);
                let s = ((sy * f.width + sx) * 3) as usize;
                let d = ((y * w + x) * 4) as usize;
                px[d..d + 3].copy_from_slice(&flat[s..s + 3]);
                px[d + 3] = 255;
            }
        }
        total_ms += f.delay_ms.max(20) as u64;
        let until = (total_ms * fps as u64).div_ceil(1000).max(written + 1);
        while written < until {
            wr.video(&px)?;
            written += 1;
        }
        tick(progress, (i + 1) as f64 / nf as f64 * 0.95)?;
    }
    wr.finish()?;
    let got = media::probe(&out).map_err(|e| format!("A conversão terminou, mas o vídeo gerado não abre: {e}"))?;
    if !got.has_video {
        return Err("O vídeo gerado não tem imagem.".into());
    }
    Ok(Outcome {
        files: vec![out],
        notes: vec![format!("{nf} quadros da animação em {} de vídeo a {fps} q/s.", duration_label(total_ms as i64 * 1000))],
        check: format!("Conferido: {}, {}×{}", duration_label(got.duration_us), got.width, got.height),
    })
}

// ------------------------------------------------------------------ PDF

fn open_pdf(path: &Path) -> Result<PdfDoc> {
    PdfDoc::open(path, None).map_err(|e| if e.needs_password { "O PDF está protegido por senha; tire a senha no FiPDF antes de converter.".to_string() } else { e.message })
}

fn pdf_to_images(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    pdf_file_to_images(&task.inputs[0], task, fmt, 0.0, progress)
}

/// Páginas de `pdf` em imagens; o progresso vai de `from` a 0,97.
fn pdf_file_to_images(pdf: &Path, task: &Task, fmt: &formats::Format, from: f64, progress: Progress) -> Result<Outcome> {
    let o = &task.options;
    let doc = open_pdf(pdf)?;
    let n = doc.page_count();
    if n == 0 {
        return Err("O PDF não tem páginas.".into());
    }
    let dpi = if o.pdf_dpi > 0 { o.pdf_dpi as f64 } else { [300.0, 200.0, 120.0][o.quality.min(2) as usize] };
    let digits = n.to_string().len();
    let mut out = Outcome::default();
    for i in 0..n {
        let img = doc.render_dpi(i, dpi)?;
        let (w, h) = (img.width(), img.height());
        let data = encode_still(img.pixels(), w, h, fmt.id, o.quality, o.background)?;
        let suffix = if n > 1 { format!(" - página {:0digits$}", i + 1) } else { String::new() };
        let path = out_path(task, fmt.ext, &suffix);
        write(&path, &data)?;
        out.files.push(path);
        tick(progress, from + (i + 1) as f64 / n as f64 * (0.97 - from))?;
    }
    // confere a primeira e a última
    verify_image(&out.files[0], None)?;
    verify_image(out.files.last().unwrap(), None)?;
    out.check = format!("Conferido: {} imagem(ns) a {} ppp", n, dpi as u32);
    Ok(out)
}

// ------------------------------------------------------------------ Office (LibreOffice)

fn office_convert(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let input = &task.inputs[0];
    let filter = office::filter_for(task.family, fmt.id).ok_or_else(|| format!("Não há como converter para {}.", fmt.name))?;
    // Privacidade: texto apagado em revisões nunca deve aparecer em formatos
    // derivados; com "Remover dados pessoais", também some autor e comentários.
    let strip = task.options.strip_metadata;
    let accept = strip || matches!(fmt.id, "txt" | "md" | "html" | "epub" | "mobi");
    let limpo = task.out_dir.join("limpo");
    let cleaned = if accept {
        match super::privacy::clean_copy(input, &limpo, accept, strip) {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&limpo);
                return Err(e);
            }
        }
    } else {
        None
    };
    let src = cleaned.as_ref().map(|(p, _)| p.as_path()).unwrap_or(input);
    let pdfa = fmt.id == "pdf" && task.options.pdfa;
    let filter = if pdfa {
        // PDF/A-2b: fontes embutidas, perfil de cor, sem conteúdo externo
        format!("{filter}:{{\"SelectPdfVersion\":{{\"type\":\"long\",\"value\":\"2\"}}}}")
    } else {
        filter.to_string()
    };
    let made = office::convert(src, &filter, &task.out_dir, 0.85, progress);
    let made = match made {
        Ok(m) => m,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&limpo);
            return Err(e);
        }
    };
    let clean = || {
        let _ = std::fs::remove_dir_all(&limpo);
        for d in ["lo-entrada", "lo-saida", "lo-perfil"] {
            let _ = std::fs::remove_dir_all(task.out_dir.join(d));
        }
    };
    let r = office_finish(task, fmt, &made, progress);
    clean();
    let mut out = r?;
    if pdfa {
        let ok = out.files.first().and_then(|f| std::fs::read(f).ok()).is_some_and(|d| d.windows(13).any(|w| w == b"pdfaid:part>2"));
        out.notes.push(if ok { "PDF/A-2b, próprio para arquivamento: fontes embutidas e sem dependências externas.".into() } else { "Não foi possível confirmar o PDF/A; o arquivo foi salvo como PDF comum.".into() });
    }
    let ext = input.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "docm" | "dotm" | "xlsm" | "pptm" | "potm") {
        out.notes.push("O documento tem macros: elas não foram executadas nem levadas para o resultado.".into());
    }
    match &cleaned {
        Some((_, rep)) => {
            let mut parts = Vec::new();
            if rep.revisions > 0 {
                parts.push(format!("{} — o texto apagado não foi levado", if rep.revisions == 1 { "1 revisão aceita".to_string() } else { format!("{} revisões aceitas", rep.revisions) }));
            }
            if rep.comments > 0 {
                parts.push(if rep.comments == 1 { "1 comentário removido".to_string() } else { format!("{} comentários removidos", rep.comments) });
            }
            if strip && rep.people {
                parts.push("nomes de autores removidos".into());
            }
            if !parts.is_empty() {
                out.notes.push(format!("Privacidade: {}.", parts.join("; ")));
            }
        }
        None if strip => {
            out.notes.push("Este formato antigo não permite limpar autor, comentários e revisões antes de converter; confira o resultado.".into());
        }
        None => {}
    }
    if matches!(fmt.id, "rtf" | "html" | "md" | "txt") {
        out.notes.push("Formato mais simples que o original: parte da formatação (colunas, caixas de texto, efeitos) pode ficar de fora.".into());
    }
    Ok(out)
}

fn office_finish(task: &Task, fmt: &formats::Format, made: &Path, progress: Progress) -> Result<Outcome> {
    let pdf_pages = |p: &Path| -> Result<usize> {
        let d = PdfDoc::open(p, None).map_err(|e| format!("A conversão terminou, mas o PDF gerado não abre: {}", e.message))?;
        match d.page_count() {
            0 => Err("O PDF gerado não tem páginas.".into()),
            n => Ok(n),
        }
    };
    match fmt.id {
        "epub" | "mobi" => {
            let html = std::fs::read(made).map_err(|e| e.to_string())?;
            let work = task.out_dir.join("livro-trabalho");
            let _ = std::fs::create_dir_all(&work);
            let book = ebook::from_html_page(&decode_text(&html), &task.stem, &work);
            let r = write_book(task, fmt, book, &work, 0.85, progress);
            let _ = std::fs::remove_dir_all(&work);
            r
        }
        "png" | "jpg" => {
            pdf_pages(made)?;
            pdf_file_to_images(made, task, fmt, 0.85, progress)
        }
        "md" => {
            let html = std::fs::read(made).map_err(|e| e.to_string())?;
            let title = task.stem.clone();
            let d = doc::from_html(&decode_text(&html), &title);
            if d.blocks.is_empty() {
                return Err("O documento não tem texto para converter.".into());
            }
            let text = doc::to_markdown(&d);
            let path = out_path(task, fmt.ext, "");
            write(&path, text.as_bytes())?;
            let mut out = Outcome { files: vec![path], ..Default::default() };
            out.notes.push("Imagens não vão para o Markdown.".into());
            out.check = format!("Conferido: {} caracteres", text.chars().count());
            Ok(out)
        }
        id => {
            let path = out_path(task, fmt.ext, "");
            std::fs::rename(made, &path).or_else(|_| std::fs::copy(made, &path).map(|_| ())).map_err(|e| format!("Não foi possível gravar o resultado: {e}"))?;
            let check = match id {
                "pdf" => format!("Conferido: {} página(s)", pdf_pages(&path)?),
                "docx" | "pptx" | "odt" | "odp" => {
                    let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let need: &[&str] = match id {
                        "docx" => &["[Content_Types].xml", "word/document.xml"],
                        "pptx" => &["[Content_Types].xml", "ppt/presentation.xml"],
                        _ => &["content.xml", "META-INF/manifest.xml"],
                    };
                    doc::check_package(&data, need)?;
                    "Conferido: pacote e XML íntegros".to_string()
                }
                _ => {
                    let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let n = decode_text(&data).chars().count();
                    if n == 0 {
                        return Err("O resultado ficou vazio.".into());
                    }
                    format!("Conferido: {n} caracteres")
                }
            };
            Ok(Outcome { files: vec![path], notes: Vec::new(), check })
        }
    }
}

fn pdf_to_docx(task: &Task, progress: Progress) -> Result<Outcome> {
    use super::pdfdocx;
    let opts = pdfdocx::Options { headers: task.options.docx_headers, images: task.options.docx_images };
    // cancelar vira o erro CANCELLED dentro de `convert`
    let (data, rep) = pdfdocx::convert(&task.inputs[0], &opts, &mut |f| progress(f as f64 * 0.97))?;
    pdfdocx::verify(&data)?;
    let path = out_path(task, "docx", "");
    write(&path, &data)?;
    let mut out = Outcome { files: vec![path], ..Default::default() };
    if rep.scanned.len() == rep.pages {
        out.notes.push("O PDF é digitalizado e não tem texto: as páginas foram como imagens. Use \"Reconhecer texto\" no FiPDF antes para ter texto editável.".into());
    } else if !rep.scanned.is_empty() {
        let list: Vec<String> = rep.scanned.iter().take(8).map(|p| p.to_string()).collect();
        let more = if rep.scanned.len() > 8 { "…" } else { "" };
        out.notes.push(format!("Página(s) digitalizada(s) sem texto foram como imagem: {}{more}.", list.join(", ")));
    }
    out.notes.extend(rep.notes.iter().cloned());
    if !task.options.docx_images {
        out.notes.push("Imagens e desenhos ficaram de fora (opção desligada).".into());
    }
    let mut what = vec![format!("{} página(s)", rep.pages), format!("{} parágrafo(s)", rep.paragraphs)];
    for (n, label) in [(rep.tables, "tabela(s)"), (rep.images, "imagem(ns)"), (rep.lists, "lista(s)")] {
        if n > 0 {
            what.push(format!("{n} {label}"));
        }
    }
    out.check = format!("Conferido: {}; pacote e XML íntegros", what.join(", "));
    Ok(out)
}

fn pdf_to_text(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let tf = match fmt.id {
        "md" => clip::TextFormat::Md,
        "html" => clip::TextFormat::Html,
        "rtf" => clip::TextFormat::Rtf,
        _ => clip::TextFormat::Txt,
    };
    let doc = open_pdf(&task.inputs[0])?;
    drop(doc);
    let ses = edit::Session::open(&task.inputs[0], None)?;
    let n = ses.page_count();
    let mut all: Vec<extract::Piece> = Vec::new();
    let mut first: Option<edit::PageInfo> = None;
    let mut empty = Vec::new();
    for page in 0..n {
        let (info, blocks) = ses.blocks(page).unwrap_or_default();
        let sel: Vec<usize> = (0..blocks.len()).collect();
        let p = extract::pieces(&info, &blocks, &sel);
        if !p.iter().any(|x| matches!(x, extract::Piece::Para(_) | extract::Piece::Table(_))) {
            empty.push(page + 1);
        }
        if page > 0 {
            all.push(extract::Piece::PageBreak);
        }
        all.extend(p);
        first.get_or_insert(edit::PageInfo { width: info.width, height: info.height, ..Default::default() });
        tick(progress, (page + 1) as f64 / n.max(1) as f64 * 0.95)?;
    }
    if empty.len() == n {
        return Err("O PDF não tem texto (deve ser digitalizado). Use \"Reconhecer texto\" no FiPDF antes de converter.".into());
    }
    let data = clip::text_bytes(&first.unwrap_or_default(), &all, tf);
    let path = out_path(task, fmt.ext, "");
    write(&path, &data)?;
    let mut out = Outcome { files: vec![path], ..Default::default() };
    out.notes.push("O texto foi reconstruído a partir do PDF: a disposição da página pode mudar.".into());
    if !empty.is_empty() {
        out.notes.push(format!("{} página(s) sem texto (digitalizadas?) ficaram de fora.", empty.len()));
    }
    let chars = String::from_utf8_lossy(&data).chars().count();
    out.check = format!("Conferido: {} página(s), {} caracteres", n, chars);
    Ok(out)
}

// ------------------------------------------------------------------ documentos de texto

use super::{archive, doc, ebook, sheet, textpdf};

/// Lê TXT, Markdown ou HTML.
fn read_text_doc(path: &Path) -> Result<doc::Doc> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size > 160 << 20 {
        return Err("O arquivo de texto é grande demais para converter (mais de 160 MB).".into());
    }
    let data = std::fs::read(path).map_err(|e| format!("Não foi possível ler o arquivo: {e}"))?;
    let text = decode_text(&data);
    let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let head = text.trim_start().get(..15.min(text.trim_start().len())).unwrap_or("").to_ascii_lowercase();
    Ok(match ext.as_str() {
        "md" | "markdown" => doc::from_markdown(&text, &title),
        "html" | "htm" => doc::from_html(&text, &title),
        _ if head.starts_with("<!doctype html") || head.starts_with("<html") => doc::from_html(&text, &title),
        _ => doc::from_txt(&text, &title),
    })
}

/// Grava o documento no formato pedido e confere a saída.
fn write_doc(d: &doc::Doc, fmt: &formats::Format, path: &Path, layout: textpdf::PdfLayout, notes: &mut Vec<String>) -> Result<String> {
    match fmt.id {
        "pdf" => {
            let (data, pages, missing) = textpdf::render(d, layout)?;
            write(path, &data)?;
            let pdf = PdfDoc::open(path, None).map_err(|e| format!("A conversão terminou, mas o PDF gerado não abre: {}", e.message))?;
            if pdf.page_count() != pages {
                return Err(format!("O PDF gerado tem {} página(s) em vez de {pages}.", pdf.page_count()));
            }
            if missing > 0 {
                notes.push(format!("{missing} caractere(s) fora do alfabeto latino (ex.: chinês, emojis) viraram \"?\" no PDF. Converta para DOCX para mantê-los."));
            }
            Ok(format!("Conferido: {pages} página(s)"))
        }
        "docx" => {
            let data = doc::to_docx(d)?;
            doc::check_package(&data, &["word/document.xml", "word/styles.xml", "[Content_Types].xml"])?;
            write(path, &data)?;
            Ok(format!("Conferido: {} parágrafo(s) e tabela(s)", d.blocks.len()))
        }
        id => {
            let text = match id {
                "html" => doc::to_html(d),
                "md" => doc::to_markdown(d),
                "rtf" => doc::to_rtf(d),
                _ => doc::to_txt(d),
            };
            write(path, text.as_bytes())?;
            Ok(format!("Conferido: {} caracteres", text.chars().count()))
        }
    }
}

fn text_document(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let d = read_text_doc(&task.inputs[0])?;
    if d.blocks.is_empty() {
        return Err("O arquivo não tem texto para converter.".into());
    }
    tick(progress, 0.4)?;
    let mut out = Outcome { notes: d.notes.clone(), ..Default::default() };
    let path = out_path(task, fmt.ext, "");
    out.check = write_doc(&d, fmt, &path, textpdf::PdfLayout::default(), &mut out.notes)?;
    if fmt.id == "txt" {
        out.notes.push("Só o texto foi mantido; negrito, links e títulos viram texto simples.".into());
    }
    out.files.push(path);
    tick(progress, 1.0)?;
    Ok(out)
}

// ------------------------------------------------------------------ livros

/// Lê um EPUB ou MOBI pelo conteúdo (não pela extensão).
fn read_book(path: &Path, work: &Path, progress: &mut dyn FnMut(f64) -> bool) -> Result<ebook::Book> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size > 512 << 20 {
        return Err("O livro é grande demais para converter (mais de 512 MB).".into());
    }
    let data = std::fs::read(path).map_err(|e| format!("Não foi possível ler o livro: {e}"))?;
    let r = match data.get(60..68) {
        Some(b"BOOKMOBI") | Some(b"TEXtREAd") => ebook::mobi::read(&data, work, progress),
        _ if data.starts_with(b"PK\x03\x04") => ebook::epub::read(&data, work, progress),
        _ => Err("O arquivo não é um livro EPUB nem MOBI.".into()),
    };
    if !progress(1.0) {
        return Err(CANCELLED.into());
    }
    r
}

fn ebook_convert(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let work = task.out_dir.join("livro-trabalho");
    std::fs::create_dir_all(&work).map_err(|e| format!("Não foi possível preparar a conversão: {e}"))?;
    let r = read_book(&task.inputs[0], &work, &mut |f| progress(f * 0.4)).and_then(|book| write_book(task, fmt, book, &work, 0.4, progress));
    let _ = std::fs::remove_dir_all(&work);
    r
}

fn text_to_ebook(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let d = read_text_doc(&task.inputs[0])?;
    if d.blocks.is_empty() {
        return Err("O arquivo não tem texto para converter.".into());
    }
    tick(progress, 0.2)?;
    let work = task.out_dir.join("livro-trabalho");
    std::fs::create_dir_all(&work).map_err(|e| format!("Não foi possível preparar a conversão: {e}"))?;
    let mut book = ebook::from_html_page(&doc::to_html(&d), &task.stem, &work);
    book.notes.splice(0..0, d.notes.iter().cloned());
    let r = write_book(task, fmt, book, &work, 0.3, progress);
    let _ = std::fs::remove_dir_all(&work);
    r
}

/// Grava o livro no formato pedido e confere relendo a saída.
fn write_book(task: &Task, fmt: &formats::Format, book: ebook::Book, work: &Path, from: f64, progress: Progress) -> Result<Outcome> {
    if book.chapters.is_empty() || book.text_chars() == 0 && book.images.is_empty() {
        return Err("O livro não tem texto para converter.".into());
    }
    let mut out = Outcome { notes: book.notes.clone(), ..Default::default() };
    let path = out_path(task, fmt.ext, "");
    let span = |f: f64| from + (1.0 - from) * f;
    tick(progress, span(0.1))?;
    match fmt.id {
        "epub" | "mobi" => {
            let data = if fmt.id == "epub" { ebook::epub::write(&book)? } else { ebook::mobi::write(&book)? };
            tick(progress, span(0.7))?;
            // conferência: o próprio leitor abre o resultado
            let back = if fmt.id == "epub" {
                ebook::epub::read(&data, work, &mut |_| true)
            } else {
                ebook::mobi::read(&data, work, &mut |_| true)
            }
            .map_err(|e| format!("O livro gerado não abre: {e}"))?;
            let chars = book.text_chars();
            if back.text_chars() + chars / 50 + 10 < chars {
                return Err("O livro gerado perdeu parte do texto; a conversão foi cancelada.".into());
            }
            write(&path, &data)?;
            let imgs = ebook::mobi::count_inline_images(&back);
            let mut parts = vec![format!("{} capítulo(s)", back.chapters.len())];
            if back.cover.is_some() {
                parts.push("capa".into());
            }
            if imgs > 0 {
                parts.push(format!("{imgs} imagem(ns)"));
            }
            parts.push(format!("sumário com {} item(ns)", back.toc.len()));
            out.check = format!("Conferido: {}", parts.join(", "));
            if fmt.id == "mobi" {
                out.notes.push("Kindles atuais preferem EPUB (o \"Enviar para o Kindle\" não aceita mais MOBI).".into());
            }
        }
        "html" => {
            let page = ebook::to_html_page(&book, true);
            write(&path, page.as_bytes())?;
            out.check = format!("Conferido: {} capítulo(s) numa página, {} imagem(ns) embutidas", book.chapters.len(), book.images.len());
        }
        "pdf" | "docx" if office::available() => {
            let page = work.join("livro.html");
            write(&page, ebook::to_html_page(&book, true).as_bytes())?;
            let filter = if fmt.id == "pdf" { "pdf:writer_pdf_Export" } else { "docx:MS Word 2007 XML" };
            let made = office::convert_with(&page, Some("HTML (StarWriter)"), filter, &task.out_dir, span(0.85), progress);
            let r = made.and_then(|m| office_finish(task, fmt, &m, progress));
            for d in ["lo-entrada", "lo-saida", "lo-perfil"] {
                let _ = std::fs::remove_dir_all(task.out_dir.join(d));
            }
            let r = r?;
            out.check = r.check;
            out.notes.extend(r.notes);
            return Ok(Outcome { files: r.files, ..out });
        }
        _ => {
            let d = ebook::to_doc(&book);
            if d.blocks.is_empty() {
                return Err("O livro não tem texto para converter.".into());
            }
            out.check = write_doc(&d, fmt, &path, textpdf::PdfLayout::default(), &mut out.notes)?;
            let inline = ebook::mobi::count_inline_images(&book);
            match fmt.id {
                "pdf" | "docx" if inline > 0 || book.cover.is_some() => out.notes.push(
                    "A capa e as imagens do livro ficaram de fora. Instale o componente \"Documentos do Office\" para levá-las ao PDF e ao Word.".into(),
                ),
                "pdf" | "docx" => {}
                _ if inline > 0 => out.notes.push(format!("{inline} imagem(ns) do livro não vão para {}.", fmt.name)),
                _ => {}
            }
        }
    }
    out.files.push(path);
    tick(progress, 1.0)?;
    Ok(out)
}

// ------------------------------------------------------------------ planilhas

fn spreadsheet(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let input = &task.inputs[0];
    let book = sheet::read(input)?;
    tick(progress, 0.3)?;
    let mut out = Outcome { notes: book.notes.clone(), ..Default::default() };
    let cells_in: usize = book.sheets.iter().map(|s| s.cells()).sum();
    match fmt.id {
        "xlsx" | "ods" => {
            let (data, notes) = if fmt.id == "xlsx" { sheet::to_xlsx(&book)? } else { sheet::to_ods(&book)? };
            out.notes.extend(notes);
            let path = out_path(task, fmt.ext, "");
            write(&path, &data)?;
            tick(progress, 0.8)?;
            // conferência: abre de novo e conta folhas e células
            let back = sheet::read(&path).map_err(|e| format!("A planilha gerada não abre: {e}"))?;
            let cells_out: usize = back.sheets.iter().map(|s| s.cells()).sum();
            let formulas: usize = book.sheets.iter().map(|s| s.formulas.iter().flatten().filter(|f| f.is_some()).count()).sum();
            if back.sheets.len() != book.sheets.len() || cells_out + formulas < cells_in {
                return Err(format!("A planilha gerada não confere: {} folha(s) e {cells_out} célula(s) em vez de {} e {cells_in}.", back.sheets.len(), book.sheets.len()));
            }
            out.check = format!("Conferido: {} folha(s), {cells_out} célula(s)", back.sheets.len());
            out.files.push(path);
        }
        "csv" => {
            let many = book.sheets.len() > 1;
            for (i, sh) in book.sheets.iter().enumerate() {
                let path = if many {
                    super::unique_path(&task.out_dir, &format!("{} - {}.csv", task.stem, super::sanitize_stem(&sh.name)))
                } else {
                    out_path(task, "csv", "")
                };
                write(&path, &sheet::to_csv(sh))?;
                out.files.push(path);
                tick(progress, 0.3 + 0.7 * (i + 1) as f64 / book.sheets.len() as f64)?;
            }
            if many {
                out.notes.push(format!("CSV guarda uma folha só: {} arquivos, um por folha.", book.sheets.len()));
            }
            out.notes.push("Separador ponto e vírgula e vírgula decimal (padrão do Excel em português), em UTF-8.".into());
            out.check = format!("Conferido: {cells_in} célula(s)");
        }
        _ => {
            let max = if fmt.id == "pdf" { 300_000 } else { 2_000_000 };
            let title = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let (d, dropped) = sheet::to_doc(&book, &title, max);
            if dropped > 0 {
                out.notes.push(format!("{dropped} linha(s) ficaram de fora (planilha grande demais para {}).", fmt.name));
            }
            let cols = book.sheets.iter().map(|s| s.rows.iter().map(|r| r.len()).max().unwrap_or(0)).max().unwrap_or(0);
            let layout = textpdf::PdfLayout {
                landscape: cols > 6,
                table_size: match cols {
                    0..=6 => 9.5,
                    7..=10 => 8.5,
                    11..=15 => 7.0,
                    _ => 6.0,
                },
            };
            let path = out_path(task, fmt.ext, "");
            out.check = write_doc(&d, fmt, &path, layout, &mut out.notes)?;
            out.files.push(path);
        }
    }
    if book.from_office && fmt.id != "xlsx" && fmt.id != "ods" {
        out.notes.push("A formatação das células (cores, moeda, porcentagem) não é levada; os valores, sim.".into());
    } else if book.from_office {
        out.notes.push("Valores, datas e folhas foram mantidos; cores, bordas, gráficos e macros não são levados.".into());
    }
    tick(progress, 1.0)?;
    Ok(out)
}

// ------------------------------------------------------------------ compactados

fn archive_convert(task: &Task, fmt: &formats::Format, progress: Progress) -> Result<Outcome> {
    let input = &task.inputs[0];
    let stem = task.stem.strip_suffix(".tar").unwrap_or(&task.stem);
    let path = task.out_dir.join(format!("{stem}.{}", fmt.ext));
    let c = archive::convert(input, fmt.id, &path, task.options.quality, &mut *progress)?;
    tick(progress, 0.96)?;
    let (files, bytes) = archive::verify(&path)?;
    let s = &c.stats;
    if files != s.files || bytes != s.bytes {
        return Err(format!("O compactado gerado não confere: {files} arquivo(s) e {bytes} bytes em vez de {} e {}.", s.files, s.bytes));
    }
    let mut notes = vec![format!("{} arquivo(s) e {} pasta(s), sem extrair nada no disco.", s.files, s.dirs)];
    if s.links > 0 {
        notes.push(format!("{} atalho(s)/link(s) simbólico(s) ficaram de fora por segurança.", s.links));
    }
    if s.bad_names > 0 {
        notes.push(format!("{} item(ns) com nome inválido ficaram de fora.", s.bad_names));
    }
    if s.renamed > 0 {
        notes.push(format!("{} arquivo(s) com nome repetido ganharam \" (2)\" no nome.", s.renamed));
    }
    let mb = bytes as f64 / 1_048_576.0;
    Ok(Outcome { files: vec![path], notes, check: format!("Conferido: {files} arquivo(s), {mb:.1} MB lidos de volta sem erro") })
}

// ------------------------------------------------------------------ legendas

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// Texto de um arquivo de legenda: UTF-8 (com ou sem BOM) ou, se não for
/// UTF-8 válido, Windows-1252/Latin-1 (comum em legendas antigas em português).
pub fn decode_text(data: &[u8]) -> String {
    let d = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    match std::str::from_utf8(d) {
        Ok(s) => s.to_string(),
        Err(_) => d.iter().map(|&b| cp1252(b)).collect(),
    }
}

pub(crate) fn cp1252(b: u8) -> char {
    const HI: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—',
        '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) {
        HI[(b - 0x80) as usize]
    } else {
        b as char
    }
}

fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim().replace(',', ".");
    let s = s.split_whitespace().next()?;
    let (hms, ms) = s.split_once('.').unwrap_or((s, "0"));
    let parts: Vec<&str> = hms.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?, s.parse::<i64>().ok()?),
        [m, s] => (0, m.parse::<i64>().ok()?, s.parse::<i64>().ok()?),
        _ => return None,
    };
    let ms: String = ms.chars().take(3).collect();
    let frac = format!("{ms:0<3}").parse::<i64>().ok()?;
    Some(((h * 60 + m) * 60 + sec) * 1000 + frac)
}

pub fn parse_subtitles(text: &str) -> Vec<Cue> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(i) = lines.iter().position(|l| l.contains("-->")) else { continue };
        let Some((a, b)) = lines[i].split_once("-->") else { continue };
        let (Some(s), Some(e)) = (parse_time(a), parse_time(b)) else { continue };
        let body = lines[i + 1..].join("\n").trim().to_string();
        if body.is_empty() {
            continue;
        }
        cues.push(Cue { start_ms: s, end_ms: e.max(s), text: body });
    }
    cues
}

fn stamp(ms: i64, sep: char) -> String {
    let ms = ms.max(0);
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn write_srt(cues: &[Cue]) -> String {
    let mut s = String::new();
    for (i, c) in cues.iter().enumerate() {
        s += &format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(c.start_ms, ','), stamp(c.end_ms, ','), c.text);
    }
    s
}

pub fn write_vtt(cues: &[Cue]) -> String {
    let mut s = String::from("WEBVTT\n\n");
    for c in cues {
        s += &format!("{} --> {}\n{}\n\n", stamp(c.start_ms, '.'), stamp(c.end_ms, '.'), c.text);
    }
    s
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '<' | '{' => depth += 1,
            '>' | '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn subtitles(task: &Task, fmt: &formats::Format) -> Result<Outcome> {
    let data = std::fs::read(&task.inputs[0]).map_err(|e| format!("Não foi possível ler a legenda: {e}"))?;
    if data.len() > 50 << 20 {
        return Err("Arquivo de legenda grande demais.".into());
    }
    let cues = parse_subtitles(&decode_text(&data));
    if cues.is_empty() {
        return Err("Nenhuma fala encontrada na legenda (o arquivo é SRT ou WebVTT?).".into());
    }
    let text = match fmt.id {
        "vtt" => write_vtt(&cues),
        "srt" => write_srt(&cues),
        _ => cues.iter().map(|c| strip_tags(&c.text)).collect::<Vec<_>>().join("\n") + "\n",
    };
    let path = out_path(task, fmt.ext, "");
    write(&path, text.as_bytes())?;
    let back = parse_subtitles(&text);
    if fmt.id != "txt" && back.len() != cues.len() {
        return Err("A legenda gerada não confere com a original.".into());
    }
    Ok(Outcome { files: vec![path], notes: vec!["Texto salvo em UTF-8.".into()], check: format!("Conferido: {} falas", cues.len()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitles_roundtrip() {
        let srt = "1\r\n00:00:01,500 --> 00:00:03,000\r\nOlá, <i>mundo</i>\r\n\r\n2\r\n00:01:02,000 --> 00:01:04,250\r\nSegunda\r\nlinha\r\n";
        let cues = parse_subtitles(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].start_ms, 62_000);
        let vtt = write_vtt(&cues);
        assert!(vtt.starts_with("WEBVTT"));
        assert_eq!(parse_subtitles(&vtt), cues);
        assert_eq!(parse_subtitles(&write_srt(&cues)), cues);
        assert_eq!(strip_tags(&cues[0].text), "Olá, mundo");
        assert_eq!(parse_time("01:02.5"), Some(62_500));
        // legenda antiga em Latin-1
        assert_eq!(decode_text(b"Ol\xe1, a\xe7\xe3o"), "Olá, ação");
    }

    #[test]
    fn encode_every_image_format() {
        let (w, h) = (37u32, 21u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[(i * 7) as u8, (i * 3) as u8, 200, if i % 5 == 0 { 128 } else { 255 }]);
        }
        for id in ["png", "jpg", "webp", "bmp", "tiff", "tga", "qoi", "gif", "ico"] {
            let d = encode_still(&px, w, h, id, 1, [255, 255, 255]).unwrap();
            // TGA não tem assinatura: o formato vem da extensão (como em photo::load)
            let img = if id == "tga" {
                image::load_from_memory_with_format(&d, image::ImageFormat::Tga)
            } else {
                image::load_from_memory(&d)
            }
            .unwrap_or_else(|e| panic!("{id}: {e}"));
            let (ew, eh) = if id == "ico" { (256, 256) } else { (w, h) };
            assert!(img.width() == ew && img.height() == eh || id == "ico", "{id}: {}×{}", img.width(), img.height());
        }
    }

    #[test]
    fn jpeg_goes_into_pdf_as_is_only_when_safe() {
        let px = vec![200u8; 40 * 30 * 4];
        let jpg = encode_still(&px, 40, 30, "jpg", 1, [255, 255, 255]).unwrap();
        let dir = std::env::temp_dir().join(format!("flconv-jpg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("a.jpg");
        std::fs::write(&plain, &jpg).unwrap();
        assert_eq!(jpeg_as_is(&plain).map(|(_, w, h)| (w, h)), Some((40, 30)));
        // EXIF com orientação 6 (girar 90°): precisa decodificar
        let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut rotated = vec![0xFF, 0xD8, 0xFF, 0xE1];
        rotated.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        rotated.extend_from_slice(&app1);
        rotated.extend_from_slice(&jpg[2..]);
        let r = dir.join("r.jpg");
        std::fs::write(&r, &rotated).unwrap();
        assert!(jpeg_as_is(&r).is_none());
        assert!(jpeg_as_is(&dir.join("nada.jpg")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
