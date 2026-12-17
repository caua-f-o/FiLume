//! Motor de Office do FiConverter: LibreOffice sem janela (módulo opcional
//! `engine-office`), chamado pelo trabalhador isolado.
//!
//! Cada conversão usa um perfil novo, criado dentro da pasta de trabalho e
//! apagado junto com ela. As travas fixas ficam no próprio motor
//! (`share/registry/filume-seguranca.xcd`, ver tools/office): sem macros nem
//! conteúdo ativo, sem acesso à rede, sem atualizar vínculos externos. O
//! LibreOffice herda o isolamento do trabalhador (Job com memória limitada e
//! integridade baixa no Windows) e só grava na pasta de trabalho; a entrada é
//! copiada para lá antes, para ele nunca mexer na pasta do original.

use crate::Result;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Id do módulo opcional com o LibreOffice.
pub const ENGINE_MODULE: &str = "engine-office";

/// Processos que o Job do trabalhador precisa aceitar numa conversão pelo
/// Office: o trabalhador, o lançador `soffice.exe` e o `soffice.bin`.
pub const PROCESSES: i32 = 3;

/// Caminho do `soffice` (FILUME_OFFICE, ou engines/office ao lado do app).
pub fn soffice() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FILUME_OFFICE").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let dir = std::env::current_exe().ok()?.parent()?.join("engines").join("office").join("program");
    let p = dir.join(if cfg!(windows) { "soffice.exe" } else { "soffice" });
    p.is_file().then_some(p)
}

/// O motor está instalado?
pub fn available() -> bool {
    soffice().is_some()
}

pub(crate) const MISSING: &str = "Para converter documentos do Office, instale o componente \"Documentos do Office\" (LibreOffice) no FiConverter.";

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with('/') { "file://" } else { "file:///" });
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Converte `input` com o filtro `--convert-to` (ex.: `"pdf"`,
/// `"docx:MS Word 2007 XML"`). Devolve o arquivo gerado (dentro de
/// `work/lo-saida`). `progress` recebe frações de 0 a `span` enquanto espera
/// e devolve `false` para cancelar.
pub fn convert(input: &Path, filter: &str, work: &Path, span: f64, progress: &mut dyn FnMut(f64) -> bool) -> Result<PathBuf> {
    convert_with(input, None, filter, work, span, progress)
}

/// Como `convert`, forçando o filtro de leitura (ex.: `"HTML (StarWriter)"`
/// para abrir uma página no Writer e não no editor da web).
pub fn convert_with(input: &Path, infilter: Option<&str>, filter: &str, work: &Path, span: f64, progress: &mut dyn FnMut(f64) -> bool) -> Result<PathBuf> {
    let exe = soffice().ok_or(MISSING)?;
    let ext = input.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let ext: String = ext.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let inbox = work.join("lo-entrada");
    let outbox = work.join("lo-saida");
    let profile = work.join("lo-perfil");
    for d in [&inbox, &outbox] {
        let _ = std::fs::remove_dir_all(d);
        std::fs::create_dir_all(d).map_err(|e| format!("Não foi possível preparar a conversão: {e}"))?;
    }
    // nome neutro: o LibreOffice nunca vê o caminho do original
    let copy = inbox.join(format!("documento.{}", if ext.is_empty() { "bin" } else { &ext }));
    std::fs::copy(input, &copy).map_err(|e| format!("Não foi possível ler {}: {e}", input.display()))?;
    let size_mb = std::fs::metadata(&copy).map(|m| m.len()).unwrap_or(0) as f64 / 1e6;
    let limit = Duration::from_secs_f64((90.0 + size_mb * 20.0).min(1200.0));

    let mut cmd = Command::new(&exe);
    cmd.args(["--headless", "--invisible", "--norestore", "--nologo", "--nodefault", "--nolockcheck", "--nofirststartwizard"])
        .arg(format!("-env:UserInstallation={}", file_url(&profile)));
    if let Some(f) = infilter {
        cmd.arg(format!("--infilter={f}"));
    }
    cmd.args(["--convert-to", filter, "--outdir"])
        .arg(&outbox)
        .arg(&copy)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("Não foi possível iniciar o LibreOffice: {e}"))?;
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        let el = t0.elapsed();
        if el > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err("O LibreOffice demorou demais e foi encerrado. O documento pode estar danificado ou ser grande demais.".into());
        }
        // avanço estimado (o LibreOffice não informa): aproxima-se de `span`
        let f = 1.0 - (-el.as_secs_f64() / (8.0 + size_mb * 2.0)).exp();
        if !progress(f * span * 0.95) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(super::exec::CANCELLED.into());
        }
        std::thread::sleep(Duration::from_millis(150));
    };
    progress(span);
    let mut made: Vec<PathBuf> = std::fs::read_dir(&outbox)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    made.sort();
    match made.into_iter().find(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false)) {
        Some(p) => Ok(p),
        None if status.success() => Err("O LibreOffice não conseguiu converter este documento (formato não reconhecido ou arquivo danificado).".into()),
        None => Err(format!("O LibreOffice parou sem converter ({status}). O documento pode estar danificado.")),
    }
}

/// Filtro do `--convert-to` para cada destino.
pub fn filter_for(family: super::Family, target: &str) -> Option<&'static str> {
    use super::Family::*;
    Some(match (family, target) {
        (Document, "pdf") => "pdf:writer_pdf_Export",
        (Presentation, "pdf" | "png" | "jpg") => "pdf:impress_pdf_Export",
        (Spreadsheet, "pdf") => "pdf:calc_pdf_Export",
        (Document, "docx") => "docx:MS Word 2007 XML",
        (Document, "odt") => "odt:writer8",
        (Document, "rtf") => "rtf:Rich Text Format",
        (Document, "txt") => "txt:Text (encoded):UTF8",
        (Document, "html" | "md" | "epub" | "mobi") => "html:HTML (StarWriter):EmbedImages",
        (Presentation, "pptx") => "pptx:Impress MS PowerPoint 2007 XML",
        (Presentation, "odp") => "odp:impress8",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(file_url(Path::new("/tmp/a b/ç")), "file:///tmp/a%20b/%C3%A7");
        assert_eq!(file_url(Path::new(r"C:\Users\x\perfil")), "file:///C:/Users/x/perfil");
    }
}
