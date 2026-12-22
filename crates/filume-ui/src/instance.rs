//! Uma janela só. O Explorador abre um processo por
//! arquivo selecionado; o primeiro vira a janela e os outros só entregam os
//! caminhos a ela (por 127.0.0.1, com um segredo aleatório) e saem.
//!
//! A eleição usa uma trava de arquivo do sistema: se o processo principal
//! cair, o sistema solta a trava e o próximo assume.

use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Caminhos recebidos de outros processos, à espera da janela.
static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CTX: OnceLock<egui::Context> = OnceLock::new();
static NAME: OnceLock<String> = OnceLock::new();

const MAX_MSG: u64 = 4 << 20;
const MAX_FILES: usize = 2000;

fn dir() -> PathBuf {
    // %TEMP% é por usuário no Windows
    std::env::temp_dir()
}

fn token() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u32(std::process::id());
    let a = h.finish();
    let mut h2 = std::collections::hash_map::RandomState::new().build_hasher();
    h2.write_u64(a);
    format!("{a:016x}{:016x}", h2.finish())
}

pub enum Role {
    /// Esta é a janela; mantenha a trava viva até o fim.
    Primary(#[allow(dead_code)] File),
    /// Os arquivos foram entregues à janela aberta: saia.
    Forwarded,
    /// Sem como coordenar (pasta temporária travada etc.): abre normal.
    Alone,
}

/// Decide quem é a janela do app `name` (nome dos arquivos de contato). Com `files` vazio, uma segunda abertura só traz a
/// janela existente para a frente.
pub fn elect(name: &str, files: &[PathBuf]) -> Role {
    let _ = NAME.set(name.to_string());
    let lock_path = dir().join(format!("{name}.trava"));
    let info_path = dir().join(format!("{name}.instancia"));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let Ok(lock) = OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path) else { return Role::Alone };
        if lock.try_lock().is_ok() {
            return match serve(&info_path) {
                Some(()) => Role::Primary(lock),
                None => Role::Alone,
            };
        }
        drop(lock);
        if send(&info_path, files) {
            return Role::Forwarded;
        }
        if Instant::now() > deadline {
            return Role::Alone;
        }
        // a janela principal ainda está abrindo
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn serve(info_path: &PathBuf) -> Option<()> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).ok()?;
    let port = listener.local_addr().ok()?.port();
    let tok = token();
    let tmp = info_path.with_extension("tmp");
    std::fs::write(&tmp, format!("{port} {tok}\n")).ok()?;
    std::fs::rename(&tmp, info_path).ok()?;
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
            let mut r = BufReader::new(conn.take(MAX_MSG));
            let mut first = String::new();
            if r.read_line(&mut first).is_err() || first.trim_end() != tok {
                continue;
            }
            let mut got = Vec::new();
            for line in r.lines().map_while(|l| l.ok()).take(MAX_FILES) {
                let p = PathBuf::from(line);
                if p.is_absolute() && p.exists() {
                    got.push(p);
                }
            }
            if let Ok(mut v) = PENDING.lock() {
                v.extend(got);
            }
            if let Some(ctx) = CTX.get() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
        }
    });
    Some(())
}

fn send(info_path: &PathBuf, files: &[PathBuf]) -> bool {
    let Ok(info) = std::fs::read_to_string(info_path) else { return false };
    let mut it = info.split_whitespace();
    let (Some(port), Some(tok)) = (it.next().and_then(|p| p.parse::<u16>().ok()), it.next()) else { return false };
    let Ok(mut s) = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(500)) else { return false };
    allow_focus();
    let mut msg = format!("{tok}\n");
    for f in files {
        // caminho absoluto: a janela pode estar em outra pasta de trabalho
        let abs = std::path::absolute(f).unwrap_or_else(|_| f.clone());
        if let Some(s) = abs.to_str() {
            if !s.contains('\n') {
                msg.push_str(s);
                msg.push('\n');
            }
        }
    }
    s.write_all(msg.as_bytes()).is_ok() && s.flush().is_ok()
}

/// A janela passa o contexto assim que existe (para acordar quando chegar algo).
pub fn attach(ctx: &egui::Context) {
    let _ = CTX.set(ctx.clone());
}

/// Caminhos que chegaram desde a última chamada.
pub fn take() -> Vec<PathBuf> {
    PENDING.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// Remove o arquivo de contato ao fechar (a trava o sistema solta sozinho).
pub fn release() {
    if let Some(n) = NAME.get() {
        let _ = std::fs::remove_file(dir().join(format!("{n}.instancia")));
    }
}

/// O Windows só deixa a janela vir para a frente se quem tem o foco (este
/// processo, recém-aberto pelo usuário) ceder a vez.
fn allow_focus() {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn AllowSetForegroundWindow(pid: u32) -> i32;
        }
        // SAFETY: função do sistema sem ponteiros; ASFW_ANY = u32::MAX.
        unsafe { AllowSetForegroundWindow(u32::MAX) };
    }
}
