//! Restauração de rostos com IA (módulo opcional `engine-faces`).
//!
//! RetinaFace (MIT) acha os rostos e os 5 pontos de cada um; GFPGAN v1.4
//! (Apache-2.0) restaura cada rosto alinhado em 512×512 no Motor de IA
//! compartilhado (ncnn: placa de vídeo via Vulkan ou CPU); o rosto volta à
//! foto com borda suave. Tudo roda no computador: nada é enviado.
//!
//! Arquivos: `engines/ai/faces/{detectar,restaurar}.{param,bin}`.

use crate::upscale::{engine_dirs, Device};
use crate::{ffi, last_error, path_c, Result};
use std::ffi::{c_void, CStr};
use std::path::PathBuf;

/// Módulo que traz os modelos (depende do `engine-ai`).
pub const ENGINE_MODULE: &str = "engine-faces";

/// Pasta dos modelos, se instalada.
pub fn model_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FILUME_FACES_MODELS") {
        return Some(PathBuf::from(d));
    }
    engine_dirs().into_iter().map(|d| d.join("faces")).find(|d| d.join("restaurar.param").is_file())
}

fn files() -> Option<[PathBuf; 4]> {
    let d = model_dir()?;
    let f = [d.join("detectar.param"), d.join("detectar.bin"), d.join("restaurar.param"), d.join("restaurar.bin")];
    f.iter().all(|p| p.is_file()).then_some(f)
}

/// Motor de IA (versão 2+) e modelos instalados?
pub fn available() -> bool {
    files().is_some() && unsafe { ffi::fl_faces_available() } != 0
}

/// Libera os modelos guardados (memória da placa).
pub fn release() {
    unsafe { ffi::fl_faces_release() }
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub faces: u32,
    pub restored: u32,
    pub device: String,
}

/// Restaura os rostos de `rgba` (w×h×4) no lugar. `strength` 0..1 mistura com
/// o rosto original. `progress(0..1)` devolve `false` para cancelar.
/// `Ok(None)` = cancelado (a imagem pode ter ficado pela metade: use uma
/// cópia). Bloqueia: use uma thread.
pub fn restore(
    rgba: &mut [u8],
    w: u32,
    h: u32,
    strength: f32,
    device: Device,
    threads: u32,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<Option<Info>> {
    if w == 0 || h == 0 || rgba.len() < w as usize * h as usize * 4 {
        return Err("imagem inválida".into());
    }
    let f = files().ok_or("os modelos de restauração de rostos não estão instalados")?;
    let c: Vec<_> = f.iter().map(|p| path_c(p)).collect::<Result<_>>()?;
    let opts = ffi::FlFacesOptions {
        det_param: c[0].as_ptr(),
        det_bin: c[1].as_ptr(),
        res_param: c[2].as_ptr(),
        res_bin: c[3].as_ptr(),
        strength: strength.clamp(0.0, 1.0),
        gpu: match device {
            Device::Auto => -1,
            Device::Cpu => -2,
            Device::Gpu(i) => i as i32,
        },
        threads: threads as i32,
    };
    extern "C" fn cb(user: *mut c_void, f: f64) -> i32 {
        let f_ = unsafe { &mut *(user as *mut &mut dyn FnMut(f64) -> bool) };
        i32::from(f_(f))
    }
    let mut pf: &mut dyn FnMut(f64) -> bool = &mut progress;
    let user = &mut pf as *mut &mut dyn FnMut(f64) -> bool as *mut c_void;
    let mut info = ffi::FlFacesInfo { faces: 0, restored: 0, device: [0; 128] };
    let r = unsafe { ffi::fl_faces_restore(rgba.as_mut_ptr(), w as i32, h as i32, &opts, Some(cb), user, &mut info) };
    match r {
        0 => Ok(Some(Info {
            faces: info.faces.max(0) as u32,
            restored: info.restored.max(0) as u32,
            device: unsafe { CStr::from_ptr(info.device.as_ptr()) }.to_string_lossy().into_owned(),
        })),
        1 => Ok(None),
        _ => Err(last_error()),
    }
}
