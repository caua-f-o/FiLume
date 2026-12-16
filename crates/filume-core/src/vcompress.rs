//! Comprimir vídeo (FiPlay): recodifica em H.264 ou H.265 no núcleo C++
//! (FFmpeg + x264/x265), por qualidade ou para caber num tamanho.

use crate::{cstr_buf, ffi, last_error, path_c, Result};
use std::ffi::c_void;
use std::path::{Path, PathBuf};

pub use crate::vsplit::ENGINE_MODULE;

/// Ok se o motor instalado tem tudo o que o Comprimir precisa.
pub fn engine() -> Result<()> {
    if unsafe { ffi::fl_vcompress_engine() } != 0 {
        return Err(last_error());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// Toca em qualquer lugar.
    H264,
    /// ~40% menor na mesma qualidade; aparelhos de 2016 em diante.
    H265,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Qualidade constante (CRF): o tamanho depende do vídeo.
    Quality(i32),
    /// Tamanho final em bytes (duas passagens).
    Size(u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub codec: Codec,
    pub target: Target,
    /// Limite do lado menor (720 = "720p", deitado ou em pé); 0 = mantém.
    pub max_height: i32,
    /// 0 = mantém.
    pub max_fps: i32,
    /// 0 rápida · 1 normal · 2 lenta.
    pub speed: i32,
    /// 0 = manter · > 0 = AAC (estéreo) · < 0 = sem áudio.
    pub audio_kbps: i32,
    /// Nível de `QUALITIES` (no modo qualidade): limita a taxa de bits pela
    /// resolução e pelo original, reduz ruído nos níveis menores e deixa o
    /// áudio "manter" mais leve. `None` = só o CRF.
    pub level: Option<usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { codec: Codec::H264, target: Target::Quality(QUALITIES[1].crf_h264), max_height: 0, max_fps: 0, speed: 1, audio_kbps: 0, level: Some(1) }
    }
}

/// Níveis de qualidade oferecidos (CRF do x264 / x265).
pub struct QualityLevel {
    pub name: &'static str,
    pub sub: &'static str,
    pub crf_h264: i32,
    pub crf_h265: i32,
}

pub const QUALITIES: [QualityLevel; 4] = [
    QualityLevel { name: "Alta", sub: "Quase igual ao original", crf_h264: 20, crf_h265: 22 },
    QualityLevel { name: "Equilibrada", sub: "Boa imagem, bem menor", crf_h264: 23, crf_h265: 26 },
    QualityLevel { name: "Compacta", sub: "Menor, com alguma perda; áudio até 128 kbps", crf_h264: 27, crf_h265: 29 },
    QualityLevel { name: "Mínima", sub: "Para enviar rápido; até 1080p, áudio 96 kbps", crf_h264: 31, crf_h265: 33 },
];

pub fn crf_for(level: usize, codec: Codec) -> i32 {
    let q = &QUALITIES[level.min(QUALITIES.len() - 1)];
    match codec {
        Codec::H264 => q.crf_h264,
        Codec::H265 => q.crf_h265,
    }
}

impl Settings {
    fn raw(&self, overwrite: bool) -> ffi::FlVCompressOptions {
        let (mode, crf, target) = match self.target {
            Target::Quality(c) => (0, c, 0),
            Target::Size(b) => (1, 23, b as i64),
        };
        ffi::FlVCompressOptions {
            codec: matches!(self.codec, Codec::H265) as i32,
            mode,
            crf,
            target_bytes: target,
            max_height: self.max_height,
            max_fps: self.max_fps,
            speed: self.speed,
            audio_kbps: self.audio_kbps,
            overwrite: overwrite as i32,
            level: self.level.map_or(-1, |l| l.min(QUALITIES.len() - 1) as i32),
        }
    }
}

/// "mp4", ou "mkv" quando o vídeo tem legendas que o MP4 não guarda.
pub fn output_ext(path: &Path) -> Result<String> {
    let c = path_c(path)?;
    let mut buf = [0 as std::ffi::c_char; 8];
    if unsafe { ffi::fl_vcompress_ext(c.as_ptr(), buf.as_mut_ptr(), buf.len() as i32) } != 0 {
        return Err(last_error());
    }
    Ok(cstr_buf(&buf))
}

/// Nome sugerido: "<nome> (comprimido).<ext>" na mesma pasta.
pub fn default_output(input: &Path, ext: &str) -> PathBuf {
    let base = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
    let dir = input.parent().map(Path::to_path_buf).unwrap_or_default();
    dir.join(format!("{base} (comprimido).{ext}"))
}

/// Dimensões de saída (pares) com o lado menor limitado a `max_side` (0 = mantém).
pub fn scaled_dims(w: i32, h: i32, max_side: i32) -> (i32, i32) {
    let even = |v: f64| ((v / 2.0).round() as i32 * 2).max(2);
    let shorter = w.min(h);
    if max_side <= 0 || shorter <= 0 || shorter <= max_side {
        return (even(w as f64), even(h as f64));
    }
    let k = max_side as f64 / shorter as f64;
    (even(w as f64 * k), even(h as f64 * k))
}

extern "C" fn progress_tramp(user: *mut c_void, part: i32, fraction: f64) -> i32 {
    // SAFETY: `user` aponta para o fechamento vivo durante a chamada.
    let f = unsafe { &mut *(user as *mut &mut dyn FnMut(usize, f64) -> bool) };
    f(part.max(0) as usize, fraction) as i32
}

/// Tamanho estimado em bytes (codifica trechos curtos). `None` = cancelado.
pub fn estimate(path: &Path, s: &Settings, mut progress: impl FnMut(f64) -> bool) -> Result<Option<u64>> {
    let c = path_c(path)?;
    let opts = s.raw(false);
    let mut f = |_: usize, x: f64| progress(x);
    let mut dynf: &mut dyn FnMut(usize, f64) -> bool = &mut f;
    let mut bytes = 0i64;
    let r = unsafe {
        ffi::fl_vcompress_estimate(c.as_ptr(), &opts, &mut bytes, Some(progress_tramp), &mut dynf as *mut _ as *mut c_void)
    };
    match r {
        0 => Ok(Some(bytes.max(0) as u64)),
        1 => Ok(None),
        _ => Err(last_error()),
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Done {
    pub bytes: u64,
    pub in_bytes: u64,
    pub width: i32,
    pub height: i32,
    pub audio_copied: i32,
    pub audio_encoded: i32,
}

pub enum Outcome {
    Done(Done),
    Cancelled,
}

/// Comprime (bloqueia; chame numa thread). Progresso: (passagem, fração do total).
pub fn run(input: &Path, output: &Path, s: &Settings, overwrite: bool, mut progress: impl FnMut(usize, f64) -> bool) -> Result<Outcome> {
    let i = path_c(input)?;
    let o = path_c(output)?;
    let opts = s.raw(overwrite);
    let mut dynf: &mut dyn FnMut(usize, f64) -> bool = &mut progress;
    let mut res = ffi::FlVCompressResult::default();
    let r = unsafe {
        ffi::fl_vcompress_run(i.as_ptr(), o.as_ptr(), &opts, Some(progress_tramp), &mut dynf as *mut _ as *mut c_void, &mut res)
    };
    match r {
        0 => Ok(Outcome::Done(Done {
            bytes: res.bytes.max(0) as u64,
            in_bytes: res.in_bytes.max(0) as u64,
            width: res.width,
            height: res.height,
            audio_copied: res.audio_copied,
            audio_encoded: res.audio_encoded,
        })),
        1 => Ok(Outcome::Cancelled),
        _ => Err(last_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(default_output(Path::new("/a/Férias.mov"), "mp4"), PathBuf::from("/a/Férias (comprimido).mp4"));
        assert_eq!(scaled_dims(1920, 1080, 720), (1280, 720));
        assert_eq!(scaled_dims(1080, 1920, 720), (720, 1280));
        assert_eq!(scaled_dims(640, 360, 720), (640, 360));
        assert_eq!(scaled_dims(640, 360, 240), (426, 240));
        assert_eq!(crf_for(0, Codec::H265), 22);
        let r = Settings { target: Target::Size(5_000_000), ..Default::default() }.raw(true);
        assert_eq!((r.mode, r.target_bytes, r.overwrite), (1, 5_000_000, 1));
    }
}
