//! Ampliação de imagens com IA (super-resolução local).
//!
//! Redes Real-ESRGAN (BSD-3) rodando no ncnn, pela placa de vídeo (Vulkan,
//! qualquer marca) ou pela CPU. Diferente de esticar pixels, a rede
//! reconstrói contornos e texturas e remove ruído e artefatos de compressão.
//! Tudo roda no computador: nada é enviado.
//!
//! A biblioteca é o Motor de IA (`engine-ai`, `engines/ai/`), compartilhado
//! com a remoção de fundo; os modelos vêm no `engine-upscale`
//! (`engines/ai/upscale/`). A escala final pode ser qualquer uma entre 1× (só
//! melhorar) e 4×.

use crate::{ffi, last_error, path_c, take_cstr, Result};

/// Módulo que traz os modelos (depende do `engine-ai`, instalado junto).
pub const ENGINE_MODULE: &str = "engine-upscale";
/// Módulo do Motor de IA (biblioteca ncnn compartilhada).
pub const AI_MODULE: &str = "engine-ai";
use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};

/// Tipo de imagem → rede usada.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Model {
    /// Fotos reais (Real-ESRGAN x4plus): recupera textura, tira JPEG e ruído.
    Photo,
    /// Desenhos, anime, logotipos (x4plus anime 6B): traços limpos.
    Illustration,
    /// Rápido (realesr-general-x4v3): 5–10× mais rápido, com controle de ruído.
    Fast,
}

impl Model {
    pub const ALL: [Model; 3] = [Model::Photo, Model::Illustration, Model::Fast];

    pub fn file(self) -> &'static str {
        match self {
            Model::Photo => "foto",
            Model::Illustration => "ilustracao",
            Model::Fast => "rapido",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Model::Photo => "Foto",
            Model::Illustration => "Ilustração",
            Model::Fast => "Rápido",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Model::Photo => "Fotos reais: recupera texturas e remove ruído e compressão",
            Model::Illustration => "Desenhos, anime, logotipos e capturas de tela: traços limpos",
            Model::Fast => "Qualquer imagem, bem mais rápido; ajuste a remoção de ruído",
        }
    }
    /// Escala nativa da rede.
    pub fn scale(self) -> u32 {
        4
    }
    /// Só o modelo rápido aceita o grau de remoção de ruído.
    pub fn has_denoise(self) -> bool {
        self == Model::Fast
    }
}

/// Onde rodar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Device {
    /// Melhor placa de vídeo; sem placa compatível, CPU.
    #[default]
    Auto,
    Cpu,
    Gpu(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuKind {
    Discrete,
    Integrated,
    Virtual,
    Software,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpu {
    pub index: u32,
    pub kind: GpuKind,
    pub memory_mb: u32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub model: Model,
    /// Tamanho final (entre o original e 4× ele).
    pub width: u32,
    pub height: u32,
    /// Remoção de ruído do modelo rápido: 0 (preserva grão) a 1 (máxima).
    pub denoise: f32,
    pub device: Device,
    /// Lado do bloco (0 = automático pela memória da placa).
    pub tile: u32,
    pub threads: u32,
}

impl Options {
    pub fn new(model: Model, width: u32, height: u32) -> Self {
        Options { model, width, height, denoise: 0.5, device: Device::Auto, tile: 0, threads: 0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// Onde rodou ("CPU (8 núcleos)" ou o nome da placa).
    pub device: String,
    pub gpu: Option<u32>,
    pub tile: u32,
    pub tiles: u32,
}

/// Pastas onde o Motor de IA pode estar (mesma ordem do núcleo C++).
pub(crate) fn engine_dirs() -> Vec<PathBuf> {
    let mut d = Vec::new();
    if let Some(e) = std::env::var_os("FILUME_AI") {
        d.push(PathBuf::from(e));
    }
    if let Some(exe) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        d.push(exe.join("engines").join("ai"));
        d.push(exe);
    }
    d
}

/// Pasta dos modelos (`upscale/` ao lado do motor), se instalada.
pub fn models_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("FILUME_UPSCALE_MODELS") {
        return Some(PathBuf::from(d));
    }
    engine_dirs().into_iter().map(|d| d.join("upscale")).find(|d| d.join("foto.param").is_file())
}

/// Arquivos (.param, .bin) de um modelo.
pub fn model_files(m: Model) -> Option<(PathBuf, PathBuf)> {
    let d = models_dir()?;
    let p = d.join(format!("{}.param", m.file()));
    let b = d.join(format!("{}.bin", m.file()));
    (p.is_file() && b.is_file()).then_some((p, b))
}

/// O motor e os modelos estão instalados?
pub fn available() -> bool {
    (unsafe { ffi::fl_upscale_available() } != 0) && models_dir().is_some()
}

/// Pasta do motor, ou o motivo de não estar disponível.
pub fn engine() -> Result<String> {
    take_cstr(unsafe { ffi::fl_upscale_engine() }).ok_or_else(last_error)
}

/// Placas de vídeo compatíveis (Vulkan). Vazio = só CPU.
pub fn gpus() -> Result<Vec<Gpu>> {
    let s = take_cstr(unsafe { ffi::fl_upscale_devices() }).ok_or_else(last_error)?;
    Ok(s.lines()
        .filter_map(|l| {
            let mut it = l.splitn(4, '\t');
            let index = it.next()?.parse().ok()?;
            let kind = match it.next()? {
                "0" => GpuKind::Discrete,
                "1" => GpuKind::Integrated,
                "2" => GpuKind::Virtual,
                _ => GpuKind::Software,
            };
            let memory_mb = it.next()?.parse().ok()?;
            Some(Gpu { index, kind, memory_mb, name: it.next()?.to_string() })
        })
        .collect())
}

/// Libera o modelo guardado (memória da placa de vídeo).
pub fn release() {
    unsafe { ffi::fl_upscale_release() }
}

/// Amplia uma imagem RGBA (não pré-multiplicada). `progress(0..1)` devolve
/// `false` para cancelar. `Ok(None)` = cancelado. Bloqueia: use uma thread.
pub fn upscale_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    o: &Options,
    mut progress: impl FnMut(f64) -> bool,
) -> Result<Option<(Vec<u8>, Info)>> {
    if rgba.len() < width as usize * height as usize * 4 || width == 0 || height == 0 {
        return Err("imagem inválida".into());
    }
    let s = o.model.scale();
    if o.width < width || o.height < height || o.width > width * s || o.height > height * s {
        return Err(format!("o tamanho final deve ficar entre 1× e {s}× o original"));
    }
    let (param, bin) = model_files(o.model).ok_or("os modelos de ampliação não estão instalados")?;
    let param_c = path_c(&param)?;
    let bin_c = path_c(&bin)?;
    let noisy = models_dir().map(|d| d.join("rapido-ruido.bin")).filter(|p| p.is_file());
    // o modelo rápido mistura dois pesos: x4v3 (remove ruído) e o "wdn"
    // (preserva); denoise = 1 é o x4v3 puro
    let (bin2_c, mix) = match (&noisy, o.model.has_denoise()) {
        (Some(p), true) => (Some(path_c(p)?), 1.0 - o.denoise.clamp(0.0, 1.0)),
        _ => (None, 0.0),
    };
    let opts = ffi::FlUpscaleOptions {
        param: param_c.as_ptr(),
        bin: bin_c.as_ptr(),
        bin2: bin2_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        mix,
        model_scale: s as i32,
        gpu: match o.device {
            Device::Auto => -1,
            Device::Cpu => -2,
            Device::Gpu(i) => i as i32,
        },
        tile: o.tile as i32,
        threads: o.threads as i32,
        out_w: o.width as i32,
        out_h: o.height as i32,
    };
    let mut out = Vec::new();
    let n = o.width as usize * o.height as usize * 4;
    out.try_reserve_exact(n).map_err(|_| "memória insuficiente para a imagem final".to_string())?;
    out.resize(n, 0);

    extern "C" fn cb(user: *mut c_void, f: f64) -> i32 {
        let f_ = unsafe { &mut *(user as *mut &mut dyn FnMut(f64) -> bool) };
        i32::from(f_(f))
    }
    let mut f: &mut dyn FnMut(f64) -> bool = &mut progress;
    let user = &mut f as *mut &mut dyn FnMut(f64) -> bool as *mut c_void;
    let mut info = ffi::FlUpscaleInfo { device: [0; 128], gpu: -1, tile: 0, tiles: 0 };
    let r = unsafe {
        ffi::fl_upscale_rgba(rgba.as_ptr(), width as i32, height as i32, &opts, out.as_mut_ptr(), Some(cb), user, &mut info)
    };
    match r {
        0 => {
            let device = unsafe { CStr::from_ptr(info.device.as_ptr()) }.to_string_lossy().into_owned();
            Ok(Some((
                out,
                Info {
                    device,
                    gpu: (info.gpu >= 0).then_some(info.gpu as u32),
                    tile: info.tile.max(0) as u32,
                    tiles: info.tiles.max(0) as u32,
                },
            )))
        }
        1 => Ok(None),
        _ => Err(last_error()),
    }
}
