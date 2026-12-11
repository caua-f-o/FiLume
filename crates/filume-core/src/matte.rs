//! Remoção de fundo com IA.
//!
//! BiRefNet (lite, MIT) rodando no Motor de IA compartilhado com a ampliação
//! (ncnn, placa de vídeo via Vulkan ou CPU). O modelo acha o assunto
//! principal; o núcleo refina a borda na resolução da foto (filtro guiado
//! pelas cores) e tira a cor do fundo das bordas semitransparentes. Tudo roda
//! no computador: nada é enviado.
//!
//! Arquivos: `engines/ai/matte/recorte.{param,bin}` (módulo `engine-matte`).

use crate::upscale::{engine_dirs, Device};
use crate::{ffi, last_error, path_c, Result};
use std::ffi::CStr;
use std::path::PathBuf;

/// Módulo que traz o modelo (depende do `engine-ai`, instalado junto).
pub const ENGINE_MODULE: &str = "engine-matte";

/// Pasta do modelo, se instalada.
pub fn model_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FILUME_MATTE_MODELS") {
        return Some(PathBuf::from(d));
    }
    engine_dirs().into_iter().map(|d| d.join("matte")).find(|d| d.join("recorte.param").is_file())
}

fn model_files() -> Option<(PathBuf, PathBuf)> {
    let d = model_dir()?;
    let (p, b) = (d.join("recorte.param"), d.join("recorte.bin"));
    (p.is_file() && b.is_file()).then_some((p, b))
}

/// O motor (versão com recorte) e o modelo estão instalados?
pub fn available() -> bool {
    model_files().is_some() && unsafe { ffi::fl_matte_available() } != 0
}

/// Libera o modelo guardado (memória).
pub fn release() {
    unsafe { ffi::fl_matte_release() }
}

fn check(rgba: &[u8], w: u32, h: u32) -> Result<usize> {
    let n = w as usize * h as usize;
    if w == 0 || h == 0 || rgba.len() < n * 4 {
        return Err("imagem inválida".into());
    }
    Ok(n)
}

/// Máscara automática do assunto (w×h, 0 = fundo, 255 = assunto) e onde
/// rodou. Bloqueia por alguns segundos: use uma thread.
pub fn predict(rgba: &[u8], w: u32, h: u32, device: Device, threads: u32) -> Result<(Vec<u8>, String)> {
    let n = check(rgba, w, h)?;
    let (param, bin) = model_files().ok_or("o modelo de recorte não está instalado")?;
    let (pc, bc) = (path_c(&param)?, path_c(&bin)?);
    let opts = ffi::FlMatteOptions {
        param: pc.as_ptr(),
        bin: bc.as_ptr(),
        gpu: match device {
            Device::Auto => -1,
            Device::Cpu => -2,
            Device::Gpu(i) => i as i32,
        },
        threads: threads as i32,
    };
    let mut alpha = vec![0u8; n];
    let mut dev = [0 as std::ffi::c_char; 128];
    let r = unsafe {
        ffi::fl_matte_predict(rgba.as_ptr(), w as i32, h as i32, &opts, alpha.as_mut_ptr(), dev.as_mut_ptr(), 128)
    };
    if r != 0 {
        return Err(last_error());
    }
    let dev = unsafe { CStr::from_ptr(dev.as_ptr()) }.to_string_lossy().into_owned();
    Ok((alpha, dev))
}

/// Retângulo em pixels da foto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Refina a borda da máscara dentro de `r` (filtro guiado pelas cores da
/// foto). `sel` (r.w×r.h, 0..255) limita onde muda; `strength` 0..1.
pub fn refine(rgba: &[u8], w: u32, h: u32, alpha: &mut [u8], r: Rect, radius: u32, strength: f32, sel: Option<&[u8]>) -> Result<()> {
    let n = check(rgba, w, h)?;
    if alpha.len() < n {
        return Err("máscara inválida".into());
    }
    if let Some(s) = sel {
        if s.len() < (r.w.max(0) as usize) * (r.h.max(0) as usize) {
            return Err("seleção inválida".into());
        }
    }
    let rc = unsafe {
        ffi::fl_matte_refine(
            rgba.as_ptr(),
            w as i32,
            h as i32,
            alpha.as_mut_ptr(),
            r.x,
            r.y,
            r.w,
            r.h,
            radius as i32,
            strength,
            sel.map_or(std::ptr::null(), |s| s.as_ptr()),
        )
    };
    if rc != 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Imagem recortada (RGBA): cores do assunto sem o fundo nas bordas e o
/// alfa da máscara.
pub fn foreground(rgba: &[u8], w: u32, h: u32, alpha: &[u8]) -> Result<Vec<u8>> {
    let n = check(rgba, w, h)?;
    if alpha.len() < n {
        return Err("máscara inválida".into());
    }
    let mut out = Vec::new();
    out.try_reserve_exact(n * 4).map_err(|_| "memória insuficiente".to_string())?;
    out.resize(n * 4, 0);
    let rc = unsafe { ffi::fl_matte_foreground(rgba.as_ptr(), w as i32, h as i32, alpha.as_ptr(), out.as_mut_ptr()) };
    if rc != 0 {
        return Err(last_error());
    }
    Ok(out)
}
