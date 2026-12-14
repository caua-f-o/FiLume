//! Exportação do projeto: compõe cada quadro, mistura o áudio e grava.

use super::compose::{compose, Sources};
use super::media::{Writer, WriterOptions};
use super::mix::{mix, sample_of, AudioSources};
use super::project::{even, Project};
use crate::Result;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub path: PathBuf,
    /// Lado menor da saída (480, 720, 1080, 2160); 0 = tamanho do projeto.
    pub short_side: u32,
    /// Quadros por segundo (num, den); None = do projeto.
    pub fps: Option<(u32, u32)>,
    pub hevc: bool,
    /// 0..51 (menor = melhor).
    pub crf: i32,
    pub speed: i32,
    pub audio_kbps: i32,
    /// Só o áudio (M4A).
    pub audio_only: bool,
}

/// Tamanho da saída para um lado menor pedido (mantém a proporção do projeto).
pub fn out_size(p: &Project, short_side: u32) -> (u32, u32) {
    let (w, h) = (p.canvas.width.max(2), p.canvas.height.max(2));
    if short_side == 0 {
        return (even(w), even(h));
    }
    let k = short_side as f64 / w.min(h) as f64;
    (even((w as f64 * k).round() as u32), even((h as f64 * k).round() as u32))
}

/// Grava em PNG uma miniatura do projeto no instante `t` (lado maior `max`).
/// Usada pela tela inicial do FiMotion.
pub fn save_thumbnail(p: &Project, t: i64, max: u32, path: &std::path::Path) -> Result<()> {
    let (cw, ch) = (p.canvas.width.max(2) as f64, p.canvas.height.max(2) as f64);
    let k = max as f64 / cw.max(ch);
    let (w, h) = (even((cw * k).round() as u32), even((ch * k).round() as u32));
    let mut src = Sources::new(false);
    let f = compose(p, t.clamp(0, (p.duration() - 1).max(0)), w, h, &mut src);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let img = image::RgbaImage::from_raw(f.w, f.h, f.px).ok_or("quadro inválido")?;
    let tmp = path.with_extension("tmp.png");
    img.save_with_format(&tmp, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Exporta. `progress(fração)` devolve false para cancelar (Ok(false)).
pub fn export(p: &Project, o: &ExportOptions, mut progress: impl FnMut(f64) -> bool) -> Result<bool> {
    let dur = p.duration();
    if dur <= 0 {
        return Err("o projeto está vazio".into());
    }
    let (fn_, fd) = o.fps.unwrap_or((p.canvas.fps_num, p.canvas.fps_den));
    let (w, h) = if o.audio_only { (0, 0) } else { out_size(p, o.short_side) };
    let has_audio = p.tracks.iter().any(|t| !t.muted && t.items.iter().any(|i| i.has_audio_part() && !i.muted));
    if o.audio_only && !has_audio {
        return Err("o projeto não tem áudio".into());
    }
    let mut wr = Writer::create(
        &o.path,
        &WriterOptions {
            width: w,
            height: h,
            fps_num: fn_,
            fps_den: fd,
            hevc: o.hevc,
            crf: o.crf,
            speed: o.speed,
            audio_kbps: if has_audio || !o.audio_only { o.audio_kbps } else { 0 },
        },
    )?;
    let mut vsrc = Sources::new(true);
    let mut asrc = AudioSources::default();
    let mut pcm: Vec<f32> = Vec::new();
    let audio_on = o.audio_kbps > 0;
    if o.audio_only {
        let total = sample_of(dur);
        let mut s = 0;
        while s < total {
            let n = (total - s).min(48_000);
            pcm.resize(n as usize * 2, 0.0);
            mix(p, s, &mut pcm, &mut asrc);
            wr.audio(&pcm)?;
            s += n;
            if !progress(s as f64 / total as f64) {
                return Ok(false);
            }
        }
    } else {
        let frame_t = |i: i64| ((i as f64) * 1e6 * fd as f64 / fn_.max(1) as f64).round() as i64;
        let frames = ((dur as f64) * fn_ as f64 / (1e6 * fd.max(1) as f64)).ceil().max(1.0) as i64;
        for i in 0..frames {
            let t = frame_t(i);
            let f = compose(p, t, w, h, &mut vsrc);
            wr.video(&f.px)?;
            if audio_on {
                let (a, b) = (sample_of(t), sample_of(frame_t(i + 1)));
                pcm.resize(((b - a).max(0) as usize) * 2, 0.0);
                mix(p, a, &mut pcm, &mut asrc);
                wr.audio(&pcm)?;
            }
            if i % 4 == 0 && !progress(i as f64 / frames as f64) {
                return Ok(false);
            }
        }
    }
    wr.finish()?;
    progress(1.0);
    Ok(true)
}

/// Tamanho final estimado (bytes): codifica alguns trechos de 2 s (um GOP)
/// espalhados pelo projeto com as mesmas opções e extrapola; o áudio entra
/// pela taxa escolhida. `progress(fração)` devolve false para cancelar (None).
pub fn estimate(p: &Project, o: &ExportOptions, mut progress: impl FnMut(f64) -> bool) -> Result<Option<u64>> {
    let dur = p.duration();
    if dur <= 0 {
        return Err("o projeto está vazio".into());
    }
    let secs = dur as f64 / 1e6;
    let has_audio = p.tracks.iter().any(|t| !t.muted && t.items.iter().any(|i| i.has_audio_part() && !i.muted));
    let audio = if has_audio || !o.audio_only { o.audio_kbps.max(0) as f64 * 1000.0 / 8.0 * secs } else { 0.0 };
    if o.audio_only {
        return Ok(Some((audio * 1.01 + 4096.0) as u64));
    }
    let (fn_, fd) = o.fps.unwrap_or((p.canvas.fps_num, p.canvas.fps_den));
    let fps = fn_ as f64 / fd.max(1) as f64;
    let (w, h) = out_size(p, o.short_side);
    let frame_t = |i: i64| ((i as f64) * 1e6 * fd as f64 / fn_.max(1) as f64).round() as i64;
    let total_frames = (secs * fps).ceil().max(1.0) as i64;
    let gop = (2.0 * fps).round().max(1.0) as i64;
    // trechos: o projeto inteiro se for curto; senão 4 a 6 GOPs espalhados
    let starts: Vec<i64> = if total_frames <= gop * 4 {
        vec![0]
    } else {
        let n = ((secs / 15.0).round() as i64).clamp(4, 6);
        (0..n).map(|k| ((total_frames - gop) * (2 * k + 1) / (2 * n)) / gop * gop).collect()
    };
    let len = if starts.len() == 1 { total_frames } else { gop };
    let ext = o.path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    let tmp_dir = crate::temp_dir();
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mut src = Sources::new(true);
    let mut bytes = 0u64;
    let mut done = 0i64;
    let work = starts.len() as i64 * len;
    for (k, &s0) in starts.iter().enumerate() {
        let tmp = tmp_dir.join(format!("filume-estimativa-{}-{k}.{ext}", std::process::id()));
        let mut wr = Writer::create(
            &tmp,
            &WriterOptions { width: w, height: h, fps_num: fn_, fps_den: fd, hevc: o.hevc, crf: o.crf, speed: o.speed, audio_kbps: 0 },
        )?;
        let mut cancelled = false;
        for i in s0..s0 + len {
            let f = compose(p, frame_t(i), w, h, &mut src);
            wr.video(&f.px)?;
            done += 1;
            if !progress(done as f64 / work as f64 * 0.98) {
                cancelled = true;
                break;
            }
        }
        if cancelled {
            drop(wr);
            let _ = std::fs::remove_file(&tmp);
            return Ok(None);
        }
        wr.finish()?;
        bytes += std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&tmp);
    }
    let sampled = (starts.len() as i64 * len) as f64;
    let video = bytes as f64 / sampled * total_frames as f64;
    progress(1.0);
    // ~1% de contêiner
    Ok(Some(((video + audio) * 1.01) as u64))
}
