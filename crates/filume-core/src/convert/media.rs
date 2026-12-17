//! Conversão de áudio e vídeo no núcleo C++ (FFmpeg): `fl_mconvert_*`.

use crate::{cstr_buf, ffi, last_error, path_c, Result};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::Path;

/// Codecs de áudio (FL_AC_*).
pub const AC_AUTO: i32 = 0;
pub const AC_AAC: i32 = 1;
pub const AC_MP3: i32 = 2;
pub const AC_OPUS: i32 = 3;
pub const AC_VORBIS: i32 = 4;
pub const AC_FLAC: i32 = 5;
pub const AC_ALAC: i32 = 6;
pub const AC_PCM: i32 = 7;
pub const AC_WMA: i32 = 8;

/// Ok se o motor instalado converte áudio e vídeo.
pub fn engine() -> Result<()> {
    if unsafe { ffi::fl_mconvert_engine() } != 0 {
        return Err(last_error());
    }
    Ok(())
}

/// O motor tem o codificador de áudio (`AC_*`)?
pub fn has_audio_codec(codec: i32) -> bool {
    unsafe { ffi::fl_mconvert_has_audio(codec) == 1 }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    pub has_video: bool,
    pub has_audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_us: i64,
    pub audio_tracks: u32,
    pub subtitle_tracks: u32,
    pub channels: u32,
    pub sample_rate: u32,
    pub video_bps: i64,
    pub audio_bps: i64,
    pub container: String,
    pub video_codec: String,
    pub audio_codec: String,
}

pub fn probe(path: &Path) -> Result<Probe> {
    let c = path_c(path)?;
    // SAFETY: FlMProbe é POD; o núcleo preenche tudo.
    let mut p: ffi::FlMProbe = unsafe { std::mem::zeroed() };
    if unsafe { ffi::fl_mconvert_probe(c.as_ptr(), &mut p) } != 0 {
        return Err(last_error());
    }
    Ok(Probe {
        has_video: p.has_video != 0,
        has_audio: p.has_audio != 0,
        width: p.width.max(0) as u32,
        height: p.height.max(0) as u32,
        fps: p.fps,
        duration_us: p.duration_us,
        audio_tracks: p.audio_tracks.max(0) as u32,
        subtitle_tracks: p.subtitle_tracks.max(0) as u32,
        channels: p.channels.max(0) as u32,
        sample_rate: p.sample_rate.max(0) as u32,
        video_bps: p.video_bps,
        audio_bps: p.audio_bps,
        container: cstr_buf(&p.container),
        video_codec: cstr_buf(&p.video_codec),
        audio_codec: cstr_buf(&p.audio_codec),
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// -1 sem vídeo · 0 automático · 1 H.264 · 2 H.265
    pub video: i32,
    /// 0 Alta · 1 Equilibrada · 2 Menor
    pub quality: i32,
    /// Lado menor máximo (0 = manter).
    pub max_height: i32,
    /// -1 sem áudio · `AC_*`
    pub audio: i32,
    /// kbps (estéreo); 0 = pela qualidade.
    pub audio_kbps: i32,
    /// 0 = manter.
    pub sample_rate: i32,
    /// 0 manter · 1 mono · 2 estéreo
    pub channels: i32,
    pub strip_metadata: bool,
    pub all_audio: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub video_copied: u32,
    pub video_encoded: u32,
    pub audio_copied: u32,
    pub audio_encoded: u32,
    pub subs_copied: u32,
    pub subs_dropped: u32,
    pub duration_us: i64,
    pub bytes: u64,
}

extern "C" fn progress_tramp(user: *mut c_void, _part: i32, fraction: f64) -> i32 {
    // SAFETY: `user` aponta para o fechamento vivo durante a chamada.
    let f = unsafe { &mut *(user as *mut &mut dyn FnMut(f64) -> bool) };
    f(fraction) as i32
}

/// Converte (bloqueia). `None` = cancelado.
pub fn run(input: &Path, output: &Path, s: &Settings, mut progress: impl FnMut(f64) -> bool) -> Result<Option<Done>> {
    let i = path_c(input)?;
    let o = path_c(output)?;
    let opts = ffi::FlMConvertOptions {
        video: s.video,
        quality: s.quality.clamp(0, 2),
        max_height: s.max_height.max(0),
        audio: s.audio,
        audio_kbps: s.audio_kbps.max(0),
        sample_rate: s.sample_rate.max(0),
        channels: s.channels.clamp(0, 2),
        strip_metadata: s.strip_metadata as i32,
        all_audio: s.all_audio as i32,
    };
    let mut dynf: &mut dyn FnMut(f64) -> bool = &mut progress;
    let mut r = ffi::FlMConvertResult::default();
    let code = unsafe { ffi::fl_mconvert_run(i.as_ptr(), o.as_ptr(), &opts, Some(progress_tramp), &mut dynf as *mut _ as *mut c_void, &mut r) };
    match code {
        0 => Ok(Some(Done {
            video_copied: r.video_copied.max(0) as u32,
            video_encoded: r.video_encoded.max(0) as u32,
            audio_copied: r.audio_copied.max(0) as u32,
            audio_encoded: r.audio_encoded.max(0) as u32,
            subs_copied: r.subs_copied.max(0) as u32,
            subs_dropped: r.subs_dropped.max(0) as u32,
            duration_us: r.duration_us,
            bytes: r.bytes.max(0) as u64,
        })),
        1 => Ok(None),
        _ => Err(last_error()),
    }
}
