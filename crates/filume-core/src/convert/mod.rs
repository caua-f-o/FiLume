//! FiConverter: conversão de arquivos com segurança.
//!
//! 1. [`inspect`] olha a entrada sem decodificá-la: recusa programas, scripts
//!    e atalhos, detecta o tipo pelo conteúdo e avisa quando a extensão mente.
//! 2. A conversão roda num processo trabalhador isolado ([`worker`]), que
//!    grava só numa pasta de trabalho temporária e confere o que gerou.
//! 3. [`deliver`] confere que as saídas estão mesmo na pasta de trabalho e as
//!    move para o destino sem sobrescrever nada (nome (2), nome (3)...).
//!    O original nunca é tocado.

pub mod archive;
mod base14;
pub mod doc;
pub mod ebook;
pub mod privacy;
pub mod pdfdocx;
pub mod exec;
pub mod formats;
pub mod media;
pub mod office;
pub mod sheet;
pub mod textpdf;
pub mod worker;

pub use exec::{Options, Outcome, Task};
pub use formats::{Family, Fidelity, Format, Group};
pub use worker::{Limits, Reply, Request, Runner};

use crate::{Detect, Kind, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// O que se sabe da entrada antes de converter.
#[derive(Clone, Debug)]
pub struct Inspect {
    pub path: PathBuf,
    pub family: Family,
    /// Formato pelo conteúdo ("MP4", "PNG"...).
    pub format: String,
    pub size: u64,
    /// Aviso para mostrar (ex.: extensão diferente do conteúdo).
    pub warning: Option<String>,
}

fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn head(path: &Path, n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    let got = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
    b.truncate(got);
    b
}

/// GIF, PNG ou WebP com mais de um quadro? (só cabeçalhos, sem decodificar)
fn animated(path: &Path, format: &str) -> bool {
    let d = head(path, 1 << 20);
    match format {
        "GIF" => d.windows(11).any(|w| w == b"NETSCAPE2.0") || d.windows(3).filter(|w| w[0] == 0x21 && w[1] == 0xF9 && w[2] == 0x04).count() > 1,
        "PNG" => {
            // acTL antes do primeiro IDAT
            let a = d.windows(4).position(|w| w == b"acTL");
            let i = d.windows(4).position(|w| w == b"IDAT");
            matches!((a, i), (Some(a), Some(i)) if a < i) || matches!((a, i), (Some(_), None))
        }
        "WEBP" => d.len() > 40 && &d[12..16] == b"VP8X" && d[20] & 0x02 != 0,
        _ => false,
    }
}

/// Confere a entrada (sem decodificá-la) e diz a família.
pub fn inspect(path: &Path) -> Result<Inspect> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Não foi possível abrir {}: {e}", path.display()))?;
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if meta.is_dir() {
        return Err(format!("{name} é uma pasta."));
    }
    if meta.len() == 0 {
        return Err(format!("{name} está vazio."));
    }
    let ext = ext_of(path);
    if formats::BLOCKED_EXTENSIONS.contains(&ext.as_str()) || formats::looks_executable(&head(path, 16)) {
        return Err(format!("{name} é um programa, script ou atalho. Por segurança, o FiConverter não abre esse tipo de arquivo."));
    }
    let info = crate::detect(path)?;
    let mut warning = None;
    if info.detect == Detect::Mismatch {
        warning = Some(format!("A extensão .{ext} não combina com o conteúdo, que é {}. Ele será convertido pelo conteúdo.", info.format));
    }
    let family = match info.kind {
        Kind::Video => Family::Video,
        Kind::Audio if info.format != "MIDI" => Family::Audio,
        Kind::Image if animated(path, &info.format) => Family::Animation,
        Kind::Image => Family::Image,
        Kind::Pdf => Family::Pdf,
        _ if matches!(ext.as_str(), "srt" | "vtt") => Family::Subtitle,
        Kind::Spreadsheet => Family::Spreadsheet,
        Kind::Text if matches!(ext.as_str(), "txt" | "text" | "md" | "markdown" | "html" | "htm" | "log") => Family::Text,
        Kind::Archive if info.format == "RAR" || ext == "rar" => {
            return Err(format!("{name}: RAR é um formato fechado e o FiConverter não consegue abrir. Abra no 7-Zip ou WinRAR e salve em ZIP ou 7z."))
        }
        Kind::Archive => Family::Archive,
        Kind::Document => Family::Document,
        Kind::Presentation => Family::Presentation,
        Kind::Ebook if matches!(info.format.as_str(), "EPUB" | "MOBI") || matches!(ext.as_str(), "epub" | "mobi" | "prc" | "pdb") => Family::Ebook,
        _ => {
            return Err(format!(
                "{name}: {} ainda não pode ser convertido pelo FiConverter.",
                if info.label.is_empty() { "este formato".to_string() } else { info.label.clone() }
            ))
        }
    };
    if warning.is_none() && matches!(ext.as_str(), "docm" | "dotm" | "xlsm" | "pptm" | "potm") {
        warning = Some("O arquivo tem macros. Elas nunca são executadas na conversão e não vão para o resultado.".into());
    }
    Ok(Inspect { path: path.to_path_buf(), family, format: info.format, size: meta.len(), warning })
}

/// `nome.ext` livre em `dir`: `nome (2).ext`, `nome (3).ext`...
pub fn unique_path(dir: &Path, file: &str) -> PathBuf {
    let p = dir.join(file);
    if !p.exists() {
        return p;
    }
    let low = file.to_ascii_lowercase();
    let double = [".tar.gz", ".tar.xz", ".tar.bz2"].iter().find(|e| low.ends_with(*e) && low.len() > e.len());
    let (stem, ext) = match (double, file.rsplit_once('.')) {
        (Some(d), _) => (file[..file.len() - d.len()].to_string(), file[file.len() - d.len()..].to_string()),
        (None, Some((s, e))) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (file.to_string(), String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap()
}

/// Move as saídas da pasta de trabalho para `dest`, sem sobrescrever.
pub fn deliver(files: &[PathBuf], workdir: &Path, dest: &Path) -> Result<Vec<PathBuf>> {
    let root = workdir.canonicalize().map_err(|e| format!("Pasta de trabalho sumiu: {e}"))?;
    std::fs::create_dir_all(dest).map_err(|e| format!("Não foi possível criar {}: {e}", dest.display()))?;
    let mut out = Vec::new();
    for f in files {
        let m = std::fs::symlink_metadata(f).map_err(|_| format!("O conversor não gerou {}", f.display()))?;
        let real = f.canonicalize().map_err(|e| e.to_string())?;
        // só arquivos comuns e de dentro da pasta de trabalho
        if !m.is_file() || real.parent() != Some(root.as_path()) {
            return Err("O conversor devolveu um caminho fora da pasta de trabalho; nada foi copiado.".into());
        }
        let name = real.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let target = unique_path(dest, &name);
        if std::fs::rename(&real, &target).is_err() {
            // outro disco: copia para um temporário no destino e renomeia
            let tmp = dest.join(format!(".{name}.fltmp"));
            std::fs::copy(&real, &tmp).map_err(|e| format!("Não foi possível gravar em {}: {e}", dest.display()))?;
            std::fs::rename(&tmp, &target).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("Não foi possível gravar {}: {e}", target.display())
            })?;
            let _ = std::fs::remove_file(&real);
        }
        out.push(target);
    }
    Ok(out)
}

/// Pasta de trabalho nova (dentro da pasta temporária do FiLume).
pub fn new_workdir() -> PathBuf {
    let mut b = [0u8; 8];
    unsafe { crate::ffi::fl_random_bytes(b.as_mut_ptr(), 8) };
    let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
    crate::temp_dir().join("converter").join(id)
}

/// Resultado de uma conversão entregue.
#[derive(Clone, Debug, Default)]
pub struct Delivered {
    pub files: Vec<PathBuf>,
    pub notes: Vec<String>,
    pub check: String,
    /// Isolamento ativo no trabalhador (bits de `fl_sandbox_enter`).
    pub sandbox: u32,
}

/// Converte de ponta a ponta: trabalhador isolado → conferência → destino.
/// `Ok(None)` = cancelado.
pub fn convert(
    runner: &Runner,
    inputs: &[PathBuf],
    family: Family,
    target: &str,
    options: &Options,
    dest: &Path,
    stem: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<Option<Delivered>> {
    let workdir = new_workdir();
    let dest = &absolute(dest);
    let task = Task {
        // o trabalhador roda dentro da pasta de trabalho: caminhos absolutos
        inputs: inputs.iter().map(|p| absolute(p)).collect(),
        family,
        target: target.to_string(),
        out_dir: workdir.clone(),
        stem: sanitize_stem(stem),
        options: options.clone(),
    };
    let r = (|| -> Result<Option<Delivered>> {
        let ans = runner.call(&Request::Convert(task), Limits::for_task(family, target), &workdir, cancel, progress)?;
        match ans.reply {
            Reply::Converted(o) => {
                let files = deliver(&o.files, &workdir, dest)?;
                Ok(Some(Delivered { files, notes: o.notes, check: o.check, sandbox: ans.sandbox }))
            }
            Reply::Cancelled => Ok(None),
            Reply::Probed(_) => Err("resposta inesperada do conversor".into()),
        }
    })();
    let _ = std::fs::remove_dir_all(&workdir);
    r
}

/// Informações de áudio/vídeo lidas no trabalhador isolado.
pub fn probe(runner: &Runner, path: &Path) -> Result<media::Probe> {
    let workdir = new_workdir();
    let never = AtomicBool::new(false);
    let r = runner.call(&Request::Probe(absolute(path)), Limits::for_probe(), &workdir, &never, &mut |_| {});
    let _ = std::fs::remove_dir_all(&workdir);
    match r?.reply {
        Reply::Probed(p) => Ok(p),
        _ => Err("resposta inesperada do conversor".into()),
    }
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Nome de arquivo seguro (sem separadores nem caracteres proibidos no Windows).
pub fn sanitize_stem(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let t = t.trim().trim_end_matches('.').trim().to_string();
    let t = if t.is_empty() { "convertido".to_string() } else { t };
    let up = t.to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if reserved.contains(&up.as_str()) {
        format!("{t}_")
    } else {
        t.chars().take(150).collect()
    }
}

/// Destino com a fidelidade para este arquivo. Para vídeo, olha os codecs:
/// MP4/MOV com H.264/H.265 já dentro é só troca de contêiner (sem perda).
pub fn fidelity_for(family: Family, target: &str, probe: Option<&media::Probe>) -> Fidelity {
    let base = formats::targets(family).into_iter().find(|(f, _)| f.id == target).map(|(_, x)| x).unwrap_or(Fidelity::Lossy);
    let Some(p) = probe else { return base };
    let vc = p.video_codec.as_str();
    let ac = p.audio_codec.as_str();
    let audio_ok_mp4 = !p.has_audio || matches!(ac, "aac" | "mp3" | "ac3" | "eac3" | "opus");
    match (family, target) {
        (Family::Video, "mp4" | "mov") if matches!(vc, "h264" | "hevc" | "av1") && audio_ok_mp4 => Fidelity::Lossless,
        (Family::Video, "avi") if matches!(vc, "h264" | "mpeg4") && (!p.has_audio || matches!(ac, "mp3" | "ac3")) => Fidelity::Lossless,
        (Family::Video | Family::Audio, "mp3") if ac == "mp3" => Fidelity::Lossless,
        (Family::Video | Family::Audio, "m4a") if ac == "aac" => Fidelity::Lossless,
        (Family::Video | Family::Audio, "ogg") if ac == "vorbis" => Fidelity::Lossless,
        (Family::Video | Family::Audio, "opus") if ac == "opus" => Fidelity::Lossless,
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitize_stem("a/b:c?"), "a_b_c_");
        assert_eq!(sanitize_stem("  "), "convertido");
        assert_eq!(sanitize_stem("con"), "con_");
        let d = std::env::temp_dir().join(format!("flconv-names-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("x.mp3"), b"1").unwrap();
        std::fs::write(d.join("x (2).mp3"), b"1").unwrap();
        assert_eq!(unique_path(&d, "x.mp3"), d.join("x (3).mp3"));
        assert_eq!(unique_path(&d, "y.mp3"), d.join("y.mp3"));
        std::fs::write(d.join("p.tar.gz"), b"1").unwrap();
        assert_eq!(unique_path(&d, "p.tar.gz"), d.join("p (2).tar.gz"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn refuses_programs() {
        let d = std::env::temp_dir().join(format!("flconv-prog-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("foto.jpg"), b"MZ\x90\x00\x03\x00\x00\x00").unwrap();
        std::fs::write(d.join("a.bat"), b"echo hi").unwrap();
        assert!(inspect(&d.join("foto.jpg")).unwrap_err().contains("programa"));
        assert!(inspect(&d.join("a.bat")).unwrap_err().contains("programa"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn deliver_refuses_outside() {
        let base = std::env::temp_dir().join(format!("flconv-dlv-{}", std::process::id()));
        let (wd, dest) = (base.join("wd"), base.join("dest"));
        std::fs::create_dir_all(&wd).unwrap();
        std::fs::write(base.join("fora.txt"), b"x").unwrap();
        std::fs::write(wd.join("ok.txt"), b"x").unwrap();
        assert!(deliver(&[wd.join("../fora.txt")], &wd, &dest).is_err());
        let got = deliver(&[wd.join("ok.txt")], &wd, &dest).unwrap();
        assert_eq!(got, vec![dest.join("ok.txt")]);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
