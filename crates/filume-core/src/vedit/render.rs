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
