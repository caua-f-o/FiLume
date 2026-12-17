//! Acesso seguro ao motor C++ do editor: leitor de quadros, leitor de áudio,
//! gravador e saída de som.

use crate::{ffi, last_error, path_c, Result};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;

/// Taxa de amostragem de todo o áudio do editor (estéreo intercalado).
pub const RATE: i64 = 48_000;

/// Imagem RGBA (alfa não pré-multiplicado).
#[derive(Clone, Default)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Frame {
    pub fn new(w: u32, h: u32) -> Frame {
        Frame { w, h, px: vec![0; w as usize * h as usize * 4] }
    }
    pub fn filled(w: u32, h: u32, c: [u8; 4]) -> Frame {
        let mut px = Vec::with_capacity(w as usize * h as usize * 4);
        for _ in 0..(w as usize * h as usize) {
            px.extend_from_slice(&c);
        }
        Frame { w, h, px }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MediaInfo {
    pub duration_us: i64,
    pub width: u32,
    pub height: u32,
    pub rotation: i32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
    /// 0 outro, 1 H.264, 2 H.265, 3 AV1, 4 VP9, 5 ProRes
    pub codec: i32,
}

/// Quadros de um vídeo em qualquer instante.
pub struct Reader {
    ptr: NonNull<ffi::FlVReader>,
    pub info: MediaInfo,
}

// SAFETY: o leitor C++ protege o próprio estado com uma trava.
unsafe impl Send for Reader {}

impl Reader {
    pub fn open(path: &Path) -> Result<Reader> {
        let c = path_c(path)?;
        let mut mi = ffi::FlVMediaInfo::default();
        let p = unsafe { ffi::fl_vreader_open(c.as_ptr(), &mut mi) };
        let ptr = NonNull::new(p).ok_or_else(last_error)?;
        Ok(Reader {
            ptr,
            info: MediaInfo {
                duration_us: mi.duration_us,
                width: mi.width.max(0) as u32,
                height: mi.height.max(0) as u32,
                rotation: mi.rotation,
                fps: mi.fps,
                has_video: mi.has_video != 0,
                has_audio: mi.has_audio != 0,
                codec: mi.codec,
            },
        })
    }

    /// Quadro exibido em `t_us`, reduzido para caber em `max_w` × `max_h`.
    pub fn frame(&mut self, t_us: i64, max_w: u32, max_h: u32, hq: bool) -> Result<(Frame, i64)> {
        // o quadro só é reduzido, nunca ampliado: a caixa não precisa passar do
        // tamanho do vídeo (senão uma caixa "sem limite" reservaria gigabytes)
        let (mut sw, mut sh) = (self.info.width, self.info.height);
        if self.info.rotation.rem_euclid(180) == 90 {
            std::mem::swap(&mut sw, &mut sh);
        }
        let (bw, bh) = if sw > 0 && sh > 0 { (max_w.min(sw), max_h.min(sh)) } else { (max_w.min(16384), max_h.min(16384)) };
        let (mw, mh) = (bw.max(2) as i32, bh.max(2) as i32);
        let cap = (mw as usize) * (mh as usize) * 4;
        if cap > i32::MAX as usize {
            return Err(format!("Quadro grande demais ({mw}×{mh})."));
        }
        let mut px = vec![0u8; cap];
        let (mut w, mut h, mut pts) = (0i32, 0i32, 0i64);
        let r = unsafe {
            ffi::fl_vreader_frame(self.ptr.as_ptr(), t_us, mw, mh, hq as i32, px.as_mut_ptr(), cap as i32, &mut w, &mut h, &mut pts)
        };
        if r != 0 {
            return Err(last_error());
        }
        px.truncate(w as usize * h as usize * 4);
        Ok((Frame { w: w as u32, h: h as u32, px }, pts))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { ffi::fl_vreader_close(self.ptr.as_ptr()) }
    }
}

/// Áudio de um arquivo como PCM float estéreo a 48 kHz.
pub struct AudioReader {
    ptr: NonNull<ffi::FlAReader>,
    pub duration_us: i64,
}

unsafe impl Send for AudioReader {}

impl AudioReader {
    pub fn open(path: &Path) -> Result<AudioReader> {
        let c = path_c(path)?;
        let mut d = 0i64;
        let p = unsafe { ffi::fl_areader_open(c.as_ptr(), &mut d) };
        Ok(AudioReader { ptr: NonNull::new(p).ok_or_else(last_error)?, duration_us: d })
    }

    /// Preenche `out` (estéreo intercalado) a partir da amostra `start` (48 kHz).
    pub fn read_samples(&mut self, start: i64, out: &mut [f32]) -> usize {
        let frames = (out.len() / 2) as i32;
        if frames == 0 {
            return 0;
        }
        // µs exatos da amostra: o leitor arredonda de volta para o mesmo índice
        let us = (start as f64 * 1e6 / RATE as f64).round() as i64;
        let n = unsafe { ffi::fl_areader_read(self.ptr.as_ptr(), us, out.as_mut_ptr(), frames) };
        n.max(0) as usize
    }
}

impl Drop for AudioReader {
    fn drop(&mut self) {
        unsafe { ffi::fl_areader_close(self.ptr.as_ptr()) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WriterOptions {
    /// 0 × 0: só áudio.
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    /// false H.264 · true H.265
    pub hevc: bool,
    pub crf: i32,
    /// 0 rápida · 1 normal · 2 lenta
    pub speed: i32,
    /// 0: sem áudio.
    pub audio_kbps: i32,
    /// Capítulos (início µs, fim µs, título); MP4/MKV/MOV.
    pub chapters: Vec<(i64, i64, String)>,
    /// Teto da taxa de vídeo junto com o CRF (kbps); 0 = sem teto.
    pub max_kbps: u32,
    /// Redução de granulado do codificador; 0 = desligada.
    pub denoise: u32,
}

/// Grava quadros RGBA e PCM num arquivo (o formato vem da extensão).
pub struct Writer {
    ptr: NonNull<ffi::FlVWriter>,
}

unsafe impl Send for Writer {}

impl Writer {
    pub fn create(path: &Path, o: &WriterOptions) -> Result<Writer> {
        let c = path_c(path)?;
        let titles: Vec<std::ffi::CString> = o.chapters.iter().map(|(_, _, t)| std::ffi::CString::new(t.replace('\0', "")).unwrap_or_default()).collect();
        let chs: Vec<ffi::FlVChapter> =
            o.chapters.iter().zip(&titles).map(|((a, b, _), t)| ffi::FlVChapter { start_us: *a, end_us: *b, title: t.as_ptr() }).collect();
        let opts = ffi::FlVWriterOptions {
            width: o.width as i32,
            height: o.height as i32,
            fps_num: o.fps_num as i32,
            fps_den: o.fps_den as i32,
            codec: o.hevc as i32,
            crf: o.crf,
            speed: o.speed,
            audio_kbps: o.audio_kbps,
            chapters: if chs.is_empty() { std::ptr::null() } else { chs.as_ptr() },
            chapter_count: chs.len() as i32,
            max_kbps: o.max_kbps.min(i32::MAX as u32) as i32,
            denoise: o.denoise.min(10_000) as i32,
        };
        let p = unsafe { ffi::fl_vwriter_open(c.as_ptr(), &opts) };
        Ok(Writer { ptr: NonNull::new(p).ok_or_else(last_error)? })
    }

    pub fn video(&mut self, rgba: &[u8]) -> Result<()> {
        if unsafe { ffi::fl_vwriter_video(self.ptr.as_ptr(), rgba.as_ptr()) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn audio(&mut self, pcm: &[f32]) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        if unsafe { ffi::fl_vwriter_audio(self.ptr.as_ptr(), pcm.as_ptr(), (pcm.len() / 2) as i32) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        let r = unsafe { ffi::fl_vwriter_finish(self.ptr.as_ptr()) };
        // Drop libera (e não há mais temporário a apagar)
        if r != 0 {
            return Err(last_error());
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        unsafe { ffi::fl_vwriter_close(self.ptr.as_ptr()) }
    }
}

type Pull = Box<dyn FnMut(&mut [f32]) + Send>;

unsafe extern "C" fn pull_tramp(user: *mut c_void, out: *mut f32, frames: i32) -> i32 {
    let f = &mut *(user as *mut Pull);
    let buf = std::slice::from_raw_parts_mut(out, frames.max(0) as usize * 2);
    f(buf);
    frames
}

/// Saída de som da prévia. `pull` é chamado de outra thread pedindo mais
/// amostras (estéreo intercalado, 48 kHz).
pub struct AudioOut {
    ptr: NonNull<ffi::FlAOut>,
    _pull: Box<Pull>,
}

unsafe impl Send for AudioOut {}
unsafe impl Sync for AudioOut {}

impl AudioOut {
    pub fn open(pull: impl FnMut(&mut [f32]) + Send + 'static) -> Option<AudioOut> {
        let b: Box<Pull> = Box::new(Box::new(pull));
        let ud = &*b as *const Pull as *mut c_void;
        let p = unsafe { ffi::fl_aout_open(pull_tramp, ud) };
        NonNull::new(p).map(|ptr| AudioOut { ptr, _pull: b })
    }
    /// Quadros já ouvidos.
    pub fn played(&self) -> i64 {
        unsafe { ffi::fl_aout_played(self.ptr.as_ptr()) }
    }
    /// Quadros já pedidos ao `pull`.
    pub fn pulled(&self) -> i64 {
        unsafe { ffi::fl_aout_pulled(self.ptr.as_ptr()) }
    }
    /// Há placa de som (senão a prévia anda só pelo relógio, em silêncio).
    pub fn has_device(&self) -> bool {
        unsafe { ffi::fl_aout_device(self.ptr.as_ptr()) != 0 }
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        // fecha antes de liberar o `pull` (a thread de som para aqui)
        unsafe { ffi::fl_aout_close(self.ptr.as_ptr()) }
    }
}
