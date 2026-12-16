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
    /// Só o intervalo [a, b) (marcas de entrada e saída); None = tudo.
    pub range: Option<(i64, i64)>,
    /// Marcadores viram capítulos (MP4/MKV).
    pub chapters: bool,
    /// Padroniza o volume do resultado para esta sonoridade (LUFS), sem
    /// passar de -1 dBFS de pico. None = como está.
    pub loudness: Option<f64>,
    /// Teto de taxa de bits das qualidades abaixo da Alta (`RateCap::NONE` = só o CRF).
    pub cap: RateCap,
}

/// Teto de taxa de bits de uma qualidade de exportação. Só o CRF gasta bits
/// copiando o granulado de vídeos de câmera (o arquivo pode sair maior que o
/// vídeo original); o teto segura isso sem mexer em conteúdo limpo (gráficos,
/// texto, telas), que fica bem abaixo dele.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RateCap {
    /// kbps para H.264 em 1080p a 30 q/s (escala com a resolução e o fps); 0 = sem teto.
    pub kbps_1080p30: u32,
    /// Redução de granulado do codificador; 0 = desligada.
    pub denoise: u32,
}

impl RateCap {
    pub const NONE: RateCap = RateCap { kbps_1080p30: 0, denoise: 0 };

    /// Teto em kbps para a saída w×h a `fps` (0 = sem teto).
    pub fn kbps(&self, w: u32, h: u32, fps: f64, hevc: bool) -> u32 {
        if self.kbps_1080p30 == 0 || w == 0 || h == 0 {
            return 0;
        }
        let px = w as f64 * h as f64 * fps.clamp(1.0, 120.0);
        let k = (px / (1920.0 * 1080.0 * 30.0)).powf(0.75);
        let kbps = self.kbps_1080p30 as f64 * k * if hevc { 0.65 } else { 1.0 };
        kbps.max(300.0) as u32
    }
}

impl Default for RateCap {
    fn default() -> Self {
        RateCap::NONE
    }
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
    let (t0, t1) = o.range.map(|(a, b)| (a.max(0), b.min(p.duration()))).unwrap_or((0, p.duration()));
    let dur = t1 - t0;
    if dur <= 0 {
        return Err(if o.range.is_some() { "o intervalo marcado está vazio".into() } else { "o projeto está vazio".into() });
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
            chapters: if o.chapters && !o.audio_only { p.chapters(t0, t1) } else { Vec::new() },
            max_kbps: o.cap.kbps(w, h, fn_ as f64 / fd.max(1) as f64, o.hevc),
            denoise: o.cap.denoise,
        },
    )?;
    let mut vsrc = Sources::new(true);
    let mut asrc = AudioSources::default();
    asrc.wait = true;
    let mut pcm: Vec<f32> = Vec::new();
    let audio_on = o.audio_kbps > 0;
    // volume padronizado: uma passada só de áudio mede o resultado (10% do progresso)
    let gain = match (o.loudness, audio_on && has_audio) {
        (Some(target), true) => {
            let mut m = super::audio::Meter::default();
            let (total, base) = (sample_of(dur), sample_of(t0));
            let mut peak = 0f32;
            let mut s = 0;
            while s < total {
                let n = (total - s).min(48_000);
                pcm.resize(n as usize * 2, 0.0);
                mix(p, base + s, &mut pcm, &mut asrc);
                m.push(&pcm);
                peak = pcm.iter().fold(peak, |a, x| a.max(x.abs()));
                s += n;
                if !progress(0.1 * s as f64 / total as f64) {
                    return Ok(false);
                }
            }
            match m.lufs() {
                Some(l) => {
                    let g = super::audio::normalize_gain(l, target);
                    // não passa de -1 dBFS de pico (o mixer corta em 0 dBFS)
                    let lim = if peak > 0.0 { 10f32.powf(-1.0 / 20.0) / peak } else { g };
                    g.min(lim.max(0.05))
                }
                None => 1.0,
            }
        }
        _ => 1.0,
    };
    let (p0, pspan) = if gain != 1.0 || o.loudness.is_some() { (0.1, 0.9) } else { (0.0, 1.0) };
    let mut progress = |f: f64| progress(p0 + pspan * f);
    let apply = |pcm: &mut [f32]| {
        if gain != 1.0 {
            for x in pcm.iter_mut() {
                *x = (*x * gain).clamp(-1.0, 1.0);
            }
        }
    };
    if o.audio_only {
        let total = sample_of(dur);
        let base = sample_of(t0);
        let mut s = 0;
        while s < total {
            let n = (total - s).min(48_000);
            pcm.resize(n as usize * 2, 0.0);
            mix(p, base + s, &mut pcm, &mut asrc);
            apply(&mut pcm);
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
            let t = t0 + frame_t(i);
            let f = compose(p, t, w, h, &mut vsrc);
            wr.video(&f.px)?;
            if audio_on {
                let (a, b) = (sample_of(t), sample_of(t0 + frame_t(i + 1)));
                pcm.resize(((b - a).max(0) as usize) * 2, 0.0);
                mix(p, a, &mut pcm, &mut asrc);
                apply(&mut pcm);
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
    let (t0, t1) = o.range.map(|(a, b)| (a.max(0), b.min(p.duration()))).unwrap_or((0, p.duration()));
    let dur = t1 - t0;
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
            &WriterOptions { width: w, height: h, fps_num: fn_, fps_den: fd, hevc: o.hevc, crf: o.crf, speed: o.speed, audio_kbps: 0, chapters: Vec::new(), max_kbps: o.cap.kbps(w, h, fn_ as f64 / fd.max(1) as f64, o.hevc), denoise: o.cap.denoise },
        )?;
        let mut cancelled = false;
        for i in s0..s0 + len {
            let f = compose(p, t0 + frame_t(i), w, h, &mut src);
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

/// Grava em PNG o quadro do arquivo de vídeo `src` no instante `t` (tamanho
/// original). Usado por "Congelar quadro".
pub fn save_frame(src: &std::path::Path, t: i64, out: &std::path::Path) -> Result<()> {
    let mut r = super::media::Reader::open(src)?;
    let (w, h) = (r.info.width.max(2), r.info.height.max(2));
    let side = w.max(h);
    let (f, _) = r.frame(t.max(0), side, side, true)?;
    if let Some(d) = out.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let img = image::RgbaImage::from_raw(f.w, f.h, f.px).ok_or("quadro inválido")?;
    let tmp = out.with_extension("tmp.png");
    img.save_with_format(&tmp, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, out).map_err(|e| e.to_string())?;
    Ok(())
}

/// Grava em `out` (MP4) o trecho [a, b) de `src` de trás para frente, com o
/// som também invertido. Decodifica em blocos do fim para o começo (cada
/// bloco é lido para a frente, que é rápido, e gravado ao contrário).
/// `progress(fração)` devolve false para cancelar (Ok(false)).
pub fn reverse_clip(src: &std::path::Path, a: i64, b: i64, out: &std::path::Path, mut progress: impl FnMut(f64) -> bool) -> Result<bool> {
    use super::media::{AudioReader, Reader};
    let mut r = Reader::open(src)?;
    let info = r.info.clone();
    if !info.has_video {
        return Err("o arquivo não tem imagem".into());
    }
    let b = if info.duration_us > 0 { b.min(info.duration_us) } else { b };
    if b - a < 1000 {
        return Err("trecho curto demais".into());
    }
    let fps = if info.fps > 1.0 { info.fps } else { 30.0 };
    let (fn_, fd) = super::project::fps_fraction(fps);
    let step = 1e6 * fd as f64 / fn_ as f64;
    let n = (((b - a) as f64) / step + 1e-3).floor().max(1.0) as i64;
    let side = info.width.max(info.height).max(2);
    let mut audio = if info.has_audio { AudioReader::open(src).ok() } else { None };
    // blocos de até ~256 MB de quadros
    let frame_bytes = (info.width.max(2) as i64) * (info.height.max(2) as i64) * 4;
    let chunk = ((256i64 << 20) / frame_bytes.max(1)).clamp(8, 240);
    let mut wr: Option<Writer> = None;
    let (mut ow, mut oh) = (0u32, 0u32);
    let mut end = n;
    let mut done = 0i64;
    while end > 0 {
        let start = (end - chunk).max(0);
        let mut frames = Vec::with_capacity((end - start) as usize);
        for i in start..end {
            // meio do quadro: não depende de arredondar o pts
            let t = a + ((i as f64 + 0.5) * step).round() as i64;
            let (f, _) = r.frame(t, side, side, true)?;
            frames.push(f);
        }
        if wr.is_none() {
            ow = even(frames[0].w);
            oh = even(frames[0].h);
            wr = Some(Writer::create(
                out,
                &WriterOptions {
                    width: ow,
                    height: oh,
                    fps_num: fn_,
                    fps_den: fd,
                    hevc: false,
                    crf: 16,
                    speed: 0,
                    audio_kbps: if audio.is_some() { 192 } else { 0 },
                    chapters: Vec::new(),
                    max_kbps: 0,
                    denoise: 0,
                },
            )?);
        }
        let w = wr.as_mut().unwrap();
        for f in frames.iter().rev() {
            if f.w == ow && f.h == oh {
                w.video(&f.px)?;
            } else {
                // tamanho ímpar ou mudou no meio: recorta/estica para o primeiro
                let img = image::RgbaImage::from_raw(f.w, f.h, f.px.clone()).ok_or("quadro inválido")?;
                let img = image::imageops::resize(&img, ow, oh, image::imageops::FilterType::Triangle);
                w.video(img.as_raw())?;
            }
            done += 1;
            if done % 8 == 0 && !progress(done as f64 / n as f64) {
                return Ok(false);
            }
        }
        if let Some(ar) = &mut audio {
            let (sa, sb) = (sample_of(a + (start as f64 * step).round() as i64), sample_of(a + (end as f64 * step).round() as i64));
            let mut pcm = vec![0f32; ((sb - sa).max(0) as usize) * 2];
            ar.read_samples(sa, &mut pcm);
            let mut rev = Vec::with_capacity(pcm.len());
            for fr in pcm.chunks_exact(2).rev() {
                rev.extend_from_slice(fr);
            }
            w.audio(&rev)?;
        }
        end = start;
    }
    wr.ok_or("nada para gravar")?.finish()?;
    progress(1.0);
    Ok(true)
}
